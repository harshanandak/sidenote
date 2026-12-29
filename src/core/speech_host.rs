//! Device-local consent and credential for the speech host's status endpoint.
use super::{provider, store_io};
use serde::{Deserialize, Serialize};
use sidenote_sync::identity::{protect, unprotect};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub mod journal;
#[cfg(test)]
mod tests;

pub(super) mod upload;

const INTERVAL: Duration = Duration::from_secs(30);
const STORE_ERROR: &str = "Could not save or read the protected speech host settings.";

pub fn settings_path() -> Result<PathBuf, String> {
    Ok(provider::secure_directory("speech-host")?.join("host.dpapi"))
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum WorkMode {
    #[default]
    Auto,
    HostOnly,
    ThisDevice,
}

impl WorkMode {
    pub fn load(settings: &Path) -> io::Result<(Self, i64)> {
        match store_io::read_bounded(&settings.with_file_name("work-mode.json"), 256) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((Self::Auto, 0)),
            Err(error) => Err(error),
        }
    }

    pub fn save(self, settings: &Path) -> io::Result<()> {
        store_io::write(
            &settings.with_file_name("work-mode.json"),
            &(self, chrono::Utc::now().timestamp_millis()),
        )
    }
}

#[derive(Default)]
pub(super) struct Progress {
    pub total: usize,
    pub sent: usize,
    pub host: usize,
    pub local: usize,
    pub gaps: usize,
}

impl Progress {
    pub fn save(&self, settings: &Path, active: Option<&journal::Journal>) {
        let running = usize::from(active.is_some());
        let sent = self.sent + usize::from(active.is_some_and(journal::Journal::acknowledged));
        let text = format!(
            "Sent {} of {}. Host finished {}. Running {} here. Finished here {}. Gaps {}.",
            sent, self.total, self.host, running, self.local, self.gaps
        );
        if progress(settings) != text {
            let _ =
                store_io::atomic_write(&settings.with_file_name("progress.txt"), text.as_bytes());
        }
    }
}

pub fn progress(settings: &Path) -> String {
    store_io::read_bounded(&settings.with_file_name("progress.txt"), 256)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default()
}

pub struct Host {
    endpoint: url::Url,
    token: Zeroizing<Vec<u8>>,
    upload_since: Option<i64>,
}

fn endpoint(base: &str) -> Result<url::Url, String> {
    let mut url = provider::parse_base_url(base)?;
    if url.scheme() != "https" {
        return Err("The speech host URL must use HTTPS.".into());
    }
    if url.path() != "/" {
        return Err("Enter the speech host URL without a path.".into());
    }
    url.set_path("/v1/host");
    Ok(url)
}

fn valid_token(token: &[u8]) -> bool {
    !token.is_empty() && token.len() <= 8192 && token.iter().all(u8::is_ascii_graphic)
}

impl Host {
    pub fn recipient(&self) -> &str {
        &self.endpoint[..url::Position::BeforePath]
    }

    pub fn save_and_consent(path: &Path, base: &str, token: &[u8]) -> Result<Self, String> {
        Self::save(path, base, token, None)
    }

    pub fn save_with_upload_consent(path: &Path, base: &str, token: &[u8]) -> Result<Self, String> {
        Self::save(
            path,
            base,
            token,
            Some(chrono::Utc::now().timestamp_millis()),
        )
    }

    fn save(
        path: &Path,
        base: &str,
        token: &[u8],
        upload_since: Option<i64>,
    ) -> Result<Self, String> {
        let endpoint = endpoint(base)?;
        if !valid_token(token) {
            return Err("Enter a device token for the speech host.".into());
        }
        let mut record = Zeroizing::new(Vec::new());
        record.extend_from_slice(endpoint[..url::Position::BeforePath].as_bytes());
        record.push(b'\n');
        record.extend_from_slice(token);
        if let Some(since) = upload_since {
            record.push(b'\n');
            record.extend_from_slice(since.to_string().as_bytes());
        }
        // Seal the recipient and token together so consent cannot carry over to an edited URL.
        let encrypted = protect(&record).map_err(|_| STORE_ERROR)?;
        store_io::atomic_write(path, &encrypted).map_err(|_| STORE_ERROR)?;
        Ok(Self {
            endpoint,
            token: Zeroizing::new(token.to_vec()),
            upload_since,
        })
    }

    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        let bytes = match store_io::read_bounded(path, 64 * 1024) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(STORE_ERROR.into()),
        };
        let record = unprotect(&bytes).map_err(|_| STORE_ERROR)?;
        let record = std::str::from_utf8(&record).map_err(|_| STORE_ERROR)?;
        let (base, token) = record.split_once('\n').ok_or(STORE_ERROR)?;
        let (token, upload_since) = match token.split_once('\n') {
            Some((token, since)) => (token, Some(since.parse::<i64>().map_err(|_| STORE_ERROR)?)),
            None => (token, None),
        };
        if !valid_token(token.as_bytes()) {
            return Err(STORE_ERROR.into());
        }
        Ok(Some(Self {
            endpoint: endpoint(base)?,
            token: Zeroizing::new(token.as_bytes().to_vec()),
            upload_since,
        }))
    }

    pub fn upload_enabled(&self) -> bool {
        self.upload_since.is_some()
    }

    pub fn stop_audio_uploads(&self, path: &Path) -> Result<Self, String> {
        Self::save(path, self.recipient(), &self.token, None)
    }

    fn get(&self, path: &str) -> Option<(u32, Zeroizing<Vec<u8>>)> {
        self.bytes(
            Request {
                method: "GET",
                path,
                headers: "",
                body: &[],
                deadline: None,
            },
            16 * 1024,
            &monotonic_ms,
        )
    }

    fn bytes(
        &self,
        call: Request<'_>,
        limit: usize,
        clock: &dyn Fn() -> i64,
    ) -> Option<(u32, Zeroizing<Vec<u8>>)> {
        let mut body = Zeroizing::new(Vec::new());
        let status = request(&self.endpoint, &self.token, call, clock, |_, data| {
            if data.len() > limit - body.len() {
                return false;
            }
            body.extend_from_slice(data);
            true
        })?;
        Some((status, body))
    }

    pub fn monitor(self, wake: impl Fn() + Send + 'static) -> Result<Monitor, String> {
        Monitor::start(INTERVAL, move || self.probe(), wake)
    }

    fn probe(&self) -> Option<Status> {
        let (status, body) = self.get("/v1/host")?;
        match status {
            401 | 403 => return Some(Status::Rejected),
            200 => {}
            _ => return None,
        }
        let host: Reply = serde_json::from_slice(&body).ok()?;
        (host.api == 1 && host.role == "server").then_some(match host.asr.state {
            Asr::Ready if host.asr.language_detection_model == Some(false) => {
                Status::NoLanguageModel
            }
            Asr::Ready if host.asr.loaded => Status::Loaded,
            Asr::Ready => Status::Ready,
            Asr::NeedsDownload | Asr::Unavailable => Status::Unavailable,
        })
    }
}

#[derive(Deserialize)]
struct Reply {
    api: u32,
    role: String,
    asr: AsrReply,
    #[serde(default)]
    speech_jobs: bool,
    #[serde(default)]
    session_retirement: bool,
}

#[derive(Deserialize)]
struct AsrReply {
    state: Asr,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default)]
    models: serde_json::Value,
    #[serde(default)]
    loaded: bool,
    /// Whether the host can tell languages apart. Older hosts do not say.
    #[serde(default)]
    language_detection_model: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Asr {
    Ready,
    #[serde(rename = "needs-download")]
    NeedsDownload,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::core) struct Deadline {
    at_ms: i64,
    execution: Instant,
}

impl Deadline {
    pub(in crate::core) fn new(at_ms: i64, now_ms: i64, tick: Instant) -> Self {
        Self {
            at_ms,
            execution: tick + Duration::from_millis(Self::remaining_at(at_ms, now_ms)),
        }
    }

    fn remaining_at(at_ms: i64, now_ms: i64) -> u64 {
        at_ms.saturating_sub(now_ms).max(0) as u64
    }

    #[cfg(test)]
    pub(in crate::core) fn remaining_ms(self, now_ms: i64) -> u64 {
        Self::remaining_at(self.at_ms, now_ms)
    }

    pub(in crate::core) fn active(self, now_ms: i64) -> bool {
        now_ms < self.at_ms
    }

    pub(in crate::core) fn execution(self) -> Instant {
        self.execution
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Checking,
    Ready,
    /// Ready, and the host has loaded its speech runtime.
    Loaded,
    /// Ready, but only for apps with one meeting language.
    NoLanguageModel,
    Rejected,
    Unavailable,
    Amber,
    Away,
}

impl Status {
    fn after(self, reply: Option<Self>) -> Self {
        match reply {
            Some(status) => status,
            None if matches!(self, Self::Amber | Self::Away) => Self::Away,
            None => Self::Amber,
        }
    }
}

pub struct Monitor {
    _stop: mpsc::Sender<()>,
    updates: mpsc::Receiver<Status>,
}

impl Monitor {
    fn start(
        interval: Duration,
        mut probe: impl FnMut() -> Option<Status> + Send + 'static,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let (stop, cancel) = mpsc::channel();
        let (send, updates) = mpsc::channel();
        std::thread::Builder::new()
            .name("speech-host-status".into())
            .spawn(move || {
                let mut status = Status::Checking;
                while cancel.try_recv() == Err(mpsc::TryRecvError::Empty) {
                    let started = Instant::now();
                    let next = status.after(probe());
                    if next != status {
                        status = next;
                        if send.send(status).is_err() {
                            break;
                        }
                        wake();
                    }
                    if cancel.recv_timeout(interval.saturating_sub(started.elapsed()))
                        != Err(mpsc::RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                }
            })
            .map_err(|_| "Could not start the speech host status check.".to_owned())?;
        Ok(Self {
            _stop: stop,
            updates,
        })
    }

    pub fn take_status(&self) -> Option<Status> {
        self.updates.try_iter().last()
    }
}

pub fn clear(path: &Path, monitor: &mut Option<Monitor>) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err("Could not clear the speech host settings.".into()),
    }
    *monitor = None;
    Ok(())
}

pub(in crate::core) fn monotonic_ms() -> i64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

struct Request<'a> {
    method: &'a str,
    path: &'a str,
    headers: &'a str,
    body: &'a [u8],
    deadline: Option<Deadline>,
}

fn request(
    url: &url::Url,
    token: &[u8],
    call: Request<'_>,
    clock: &dyn Fn() -> i64,
    read_body: impl FnMut(u32, &[u8]) -> bool,
) -> Option<u32> {
    request_with_upload_limit(
        url,
        token,
        call,
        clock,
        10_000,
        #[cfg(test)]
        None,
        read_body,
    )
}

fn request_timeout(deadline: i64, clock: &dyn Fn() -> i64) -> impl Fn(i64) -> Option<i32> {
    move |cap| {
        let ms = deadline.saturating_sub(clock()).clamp(0, cap);
        (ms > 0).then_some(ms as i32)
    }
}

/// One full write needs about 820 bytes/s at the ten-second stall limit.
const UPLOAD_CHUNK: usize = 8192;

fn write_upload(
    body: &[u8],
    stall_ms: i64,
    timeout: impl Fn(i64) -> Option<i32>,
    mut write: impl FnMut(&[u8], i32) -> Option<usize>,
) -> Option<()> {
    for mut chunk in body.chunks(UPLOAD_CHUNK) {
        while !chunk.is_empty() {
            let written = write(chunk, timeout(stall_ms)?)?;
            if written == 0 {
                return None;
            }
            chunk = chunk.get(written..)?;
        }
    }
    Some(())
}

#[cfg(test)]
#[derive(Debug, Default)]
struct UploadTiming {
    accepted: Option<Duration>,
    first_body_byte: Option<Duration>,
    setup_done_ms: Option<i64>,
    sent_headers_ms: Option<i64>,
    last_progress_ms: Option<i64>,
    bytes_written: usize,
    last_write_start_ms: Option<i64>,
    last_write_budget_ms: Option<i32>,
    last_write_end_ms: Option<i64>,
}

fn request_with_upload_limit(
    url: &url::Url,
    token: &[u8],
    call: Request<'_>,
    clock: &dyn Fn() -> i64,
    stall_ms: i64,
    #[cfg(test)] mut timing: Option<&mut UploadTiming>,
    mut read_body: impl FnMut(u32, &[u8]) -> bool,
) -> Option<u32> {
    use std::{ffi::c_void, ptr};
    use windows_sys::{Win32::Networking::WinHttp::*, core::w};

    struct Handle(ptr::NonNull<c_void>);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { WinHttpCloseHandle(self.0.as_ptr()) };
        }
    }
    let host: Vec<u16> = url
        .host_str()?
        .trim_matches(['[', ']'])
        .encode_utf16()
        .chain([0])
        .collect();
    let mut auth = Zeroizing::new(Vec::with_capacity(24 + token.len()));
    auth.extend("Authorization: Bearer ".encode_utf16());
    auth.extend(token.iter().map(|&b| u16::from(b)));
    auth.extend([13, 10]);
    auth.extend(call.headers.encode_utf16());
    let method: Vec<u16> = call.method.encode_utf16().chain([0]).collect();
    let path: Vec<u16> = call.path.encode_utf16().chain([0]).collect();
    let len = u32::try_from(call.body.len()).ok()?;
    let flags = if cfg!(test) && url.host_str() == Some("127.0.0.1") {
        0
    } else {
        WINHTTP_FLAG_SECURE
    };
    let start = clock();
    let upload = call.method == "PUT";
    let default = start.saturating_add(if upload { 105_000 } else { 15_000 });
    let deadline = call
        .deadline
        .map_or(default, |deadline| deadline.at_ms.min(default));
    let timeout = request_timeout(deadline, clock);
    // These buffers outlive the synchronous calls; each handle is closed in reverse order.
    unsafe {
        let handle = |raw| ptr::NonNull::new(raw).map(Handle);
        let session = handle(WinHttpOpen(
            w!("Sidenote"),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        ))?;
        let ms = timeout(5000)?;
        if WinHttpSetTimeouts(session.0.as_ptr(), ms, ms, ms, ms) == 0 {
            return None;
        }
        let connection = handle(WinHttpConnect(
            session.0.as_ptr(),
            host.as_ptr(),
            url.port_or_known_default()?,
            0,
        ))?;
        let request = handle(WinHttpOpenRequest(
            connection.0.as_ptr(),
            method.as_ptr(),
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            flags,
        ))?;
        let raw = request.0.as_ptr();
        let disabled =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        let option_bytes = std::mem::size_of::<u32>() as u32;
        let inline = if upload { 0 } else { len };
        #[cfg(test)]
        if let Some(t) = timing.as_deref_mut() {
            t.setup_done_ms = Some(clock());
        }
        if WinHttpSetOption(
            raw,
            WINHTTP_OPTION_DISABLE_FEATURE,
            ptr::from_ref(&disabled).cast(),
            option_bytes,
        ) == 0
            || (upload && WinHttpSetTimeouts(raw, ms, ms, timeout(stall_ms)?, ms) == 0)
            || WinHttpSendRequest(
                raw,
                auth.as_ptr(),
                auth.len() as u32,
                if inline == 0 {
                    ptr::null()
                } else {
                    call.body.as_ptr().cast()
                },
                inline,
                len,
                0,
            ) == 0
        {
            return None;
        }
        if upload {
            #[cfg(test)]
            if let Some(t) = timing.as_deref_mut() {
                t.sent_headers_ms = Some(clock());
            }
            write_upload(call.body, stall_ms, &timeout, |chunk, ms| {
                let mut written = 0;
                #[cfg(test)]
                if let Some(t) = timing.as_deref_mut() {
                    t.last_write_start_ms = Some(clock());
                    t.last_write_budget_ms = Some(ms);
                }
                let failed = WinHttpSetTimeouts(raw, ms, ms, ms, ms) == 0
                    || WinHttpWriteData(
                        raw,
                        chunk.as_ptr().cast(),
                        chunk.len() as u32,
                        &mut written,
                    ) == 0;
                #[cfg(test)]
                if let Some(t) = timing.as_deref_mut() {
                    t.last_write_end_ms = Some(clock());
                    if !failed && written > 0 {
                        t.last_progress_ms = t.last_write_end_ms;
                        t.bytes_written += written as usize;
                    }
                }
                if failed {
                    return None;
                }
                Some(written as usize)
            })?;
        }
        let ms = timeout(if upload { 100_000 } else { 5000 })?;
        if WinHttpSetTimeouts(raw, ms, ms, ms, ms) == 0
            || WinHttpReceiveResponse(raw, ptr::null_mut()) == 0
            || clock() >= deadline
        {
            return None;
        }
        let mut status = 0u32;
        if WinHttpQueryHeaders(
            raw,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            ptr::from_mut(&mut status).cast(),
            &mut { option_bytes },
            ptr::null_mut(),
        ) == 0
        {
            return None;
        }
        if !matches!(status, 200 | 201) {
            return Some(status);
        }
        let mut bytes = Zeroizing::new([0u8; 4096]);
        loop {
            let mut read = 0;
            let ms = timeout(5000)?;
            if WinHttpSetTimeouts(raw, ms, ms, ms, ms) == 0
                || WinHttpReadData(
                    raw,
                    bytes.as_mut_ptr().cast(),
                    bytes.len() as u32,
                    &mut read,
                ) == 0
                || clock() >= deadline
            {
                return None;
            }
            if read == 0 {
                return Some(status);
            }
            if !read_body(status, &bytes[..read as usize]) {
                return None;
            }
        }
    }
}
