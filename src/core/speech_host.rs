//! Device-local consent and credential for the speech host's status endpoint.
use super::{provider, store_io};
use serde::{Deserialize, Serialize};
use sidenote_sync::identity::{protect, unprotect};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    ffi::c_void,
    fs, io,
    path::{Path, PathBuf},
    ptr,
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, mpsc},
    time::{Duration, Instant},
};
use windows_sys::{Win32::Networking::WinHttp::*, core::w};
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
    /// HANDLE_CLOSING callbacks received for this call's request handle.
    closings: Arc<AtomicUsize>,
}

struct Handle(ptr::NonNull<c_void>);

impl Handle {
    fn new(raw: *mut c_void) -> Option<Self> {
        ptr::NonNull::new(raw).map(Self)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this is the only owner of an open WinHTTP handle.
        unsafe { WinHttpCloseHandle(self.0.as_ptr()) };
    }
}

#[derive(Default)]
struct Signals {
    /// Completion status and its byte count.
    completion: Option<(u32, usize)>,
    closed: bool,
}

/// What the status callback shares with the calling thread.
#[derive(Default)]
struct Exchange {
    signals: Mutex<Signals>,
    changed: Condvar,
    #[cfg(test)]
    closings: Arc<AtomicUsize>,
}

impl Exchange {
    /// Never hold this across a WinHTTP call: the callback can run inside it.
    fn lock(&self) -> MutexGuard<'_, Signals> {
        self.signals.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The callback owns one `Arc<Exchange>` count and releases it on HANDLE_CLOSING, so the
/// waiting thread cannot free the lock while this thread is still notifying it. Completions
/// notify under the lock: once the caller runs, it may close the handle and end that count.
/// A panic here aborts: `extern "system"` does not unwind.
unsafe extern "system" fn on_status(
    _handle: *mut c_void,
    context: usize,
    status: u32,
    info: *mut c_void,
    info_len: u32,
) {
    let context = context as *const Exchange;
    if context.is_null() {
        return;
    }
    if status == WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING {
        // SAFETY: this is the handle's last callback, so the count is taken back once.
        let exchange = unsafe { Arc::from_raw(context) };
        #[cfg(test)]
        exchange.closings.fetch_add(1, Ordering::SeqCst);
        exchange.lock().closed = true;
        exchange.changed.notify_all();
        return;
    }
    let count = match status {
        // SAFETY: WinHTTP passes a DWORD that is valid during this callback.
        WINHTTP_CALLBACK_STATUS_WRITE_COMPLETE if !info.is_null() => unsafe {
            info.cast::<u32>().read_unaligned() as usize
        },
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => info_len as usize,
        WINHTTP_CALLBACK_STATUS_WRITE_COMPLETE
        | WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE
        | WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE
        | WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => 0,
        _ => return,
    };
    // SAFETY: the callback's count is held until HANDLE_CLOSING.
    let exchange = unsafe { &*context };
    let mut signals = exchange.lock();
    signals.completion = Some((status, count));
    exchange.changed.notify_all();
}

/// An asynchronous request handle. Dropping it cancels any operation and returns only after
/// HANDLE_CLOSING, so buffers given to WinHTTP must be declared before it.
struct AsyncRequest {
    raw: *mut c_void,
    exchange: Arc<Exchange>,
}

impl AsyncRequest {
    /// Sets the context here, not only in WinHttpSendRequest, so HANDLE_CLOSING arrives even if
    /// the send fails at once. windows-sys 0.59 lacks WINHTTP_CALLBACK_FLAG_HANDLES (the two
    /// HANDLE_ statuses together) and WINHTTP_INVALID_STATUS_CALLBACK (all bits set).
    ///
    /// # Safety
    /// `handle` must be a request handle of an asynchronous session with no callback yet.
    unsafe fn new(handle: Handle, exchange: Exchange) -> Option<Self> {
        let raw = handle.0.as_ptr();
        let exchange = Arc::new(exchange);
        let context = Arc::into_raw(exchange.clone());
        let value = context as usize;
        // SAFETY: the handle is open and `value` is read during the call.
        let ready = unsafe {
            WinHttpSetOption(
                raw,
                WINHTTP_OPTION_CONTEXT_VALUE,
                ptr::from_ref(&value).cast(),
                std::mem::size_of::<usize>() as u32,
            ) != 0
                && !WinHttpSetStatusCallback(
                    raw,
                    Some(on_status),
                    WINHTTP_CALLBACK_FLAG_SENDREQUEST_COMPLETE
                        | WINHTTP_CALLBACK_FLAG_WRITE_COMPLETE
                        | WINHTTP_CALLBACK_FLAG_HEADERS_AVAILABLE
                        | WINHTTP_CALLBACK_FLAG_READ_COMPLETE
                        | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR
                        | WINHTTP_CALLBACK_STATUS_HANDLE_CREATED
                        | WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING,
                    0,
                )
                .is_some_and(|previous| previous as usize == usize::MAX)
        };
        if !ready {
            // SAFETY: no callback was installed, so nothing else will take this count back.
            drop(unsafe { Arc::from_raw(context) });
            return None;
        }
        std::mem::forget(handle);
        Some(Self { raw, exchange })
    }

    fn context(&self) -> usize {
        Arc::as_ptr(&self.exchange) as usize
    }

    /// Starts one operation and waits up to `ms` for `expected`, returning its byte count.
    /// A completion that arrives together with the limit still counts.
    ///
    /// # Safety
    /// `start` must begin exactly the operation `expected` completes, with buffers that
    /// outlive `self`. After `None` the operation may still be running: only drop `self`.
    unsafe fn run(
        &self,
        expected: u32,
        ms: i32,
        start: impl FnOnce(*mut c_void) -> i32,
    ) -> Option<usize> {
        let limit = Duration::from_millis(ms.max(0) as u64);
        let started = Instant::now();
        self.exchange.lock().completion = None;
        if start(self.raw) == 0 {
            return None;
        }
        let left = limit.saturating_sub(started.elapsed());
        let (mut signals, _) = self
            .exchange
            .changed
            .wait_timeout_while(self.exchange.lock(), left, |p| p.completion.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        let (status, count) = signals.completion.take()?;
        (status == expected).then_some(count)
    }
}

/// The wait is unbounded on purpose: until HANDLE_CLOSING, WinHTTP may use the borrowed body.
impl Drop for AsyncRequest {
    fn drop(&mut self) {
        // SAFETY: `new` took over the open handle, and no lock is held here.
        unsafe { WinHttpCloseHandle(self.raw) };
        let _closed = self
            .exchange
            .changed
            .wait_while(self.exchange.lock(), |p| !p.closed)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// The send wait allows for all four phases WinHTTP times apart: resolve, connect, send, receive.
fn request_with_upload_limit(
    url: &url::Url,
    token: &[u8],
    call: Request<'_>,
    clock: &dyn Fn() -> i64,
    stall_ms: i64,
    #[cfg(test)] mut timing: Option<&mut UploadTiming>,
    mut read_body: impl FnMut(u32, &[u8]) -> bool,
) -> Option<u32> {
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
    let mut bytes = Zeroizing::new([0u8; 4096]);
    // SAFETY: each buffer WinHTTP uses is declared before `request`, whose drop waits for it.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("Sidenote"),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_ASYNC,
        ))?;
        let ms = timeout(5000)?;
        if WinHttpSetTimeouts(session.0.as_ptr(), ms, ms, ms, ms) == 0 {
            return None;
        }
        let connection = Handle::new(WinHttpConnect(
            session.0.as_ptr(),
            host.as_ptr(),
            url.port_or_known_default()?,
            0,
        ))?;
        let request = Handle::new(WinHttpOpenRequest(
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
        {
            return None;
        }
        let send_ms = timeout(15_000 + if upload { stall_ms } else { 5000 })?;
        let request = AsyncRequest::new(
            request,
            Exchange {
                #[cfg(test)]
                closings: timing
                    .as_deref()
                    .map(|t| t.closings.clone())
                    .unwrap_or_default(),
                ..Exchange::default()
            },
        )?;
        let context = request.context();
        request.run(
            WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE,
            send_ms,
            |raw| {
                WinHttpSendRequest(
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
                    context,
                )
            },
        )?;
        if upload {
            #[cfg(test)]
            if let Some(t) = timing.as_deref_mut() {
                t.sent_headers_ms = Some(clock());
            }
            write_upload(call.body, stall_ms, &timeout, |chunk, ms| {
                #[cfg(test)]
                if let Some(t) = timing.as_deref_mut() {
                    t.last_write_start_ms = Some(clock());
                    t.last_write_budget_ms = Some(ms);
                }
                let written = if WinHttpSetTimeouts(raw, ms, ms, ms, ms) == 0 {
                    None
                } else {
                    request.run(WINHTTP_CALLBACK_STATUS_WRITE_COMPLETE, ms, |raw| {
                        WinHttpWriteData(
                            raw,
                            chunk.as_ptr().cast(),
                            chunk.len() as u32,
                            ptr::null_mut(),
                        )
                    })
                };
                #[cfg(test)]
                if let Some(t) = timing.as_deref_mut() {
                    t.last_write_end_ms = Some(clock());
                    if let Some(count) = written.filter(|&count| count > 0) {
                        t.last_progress_ms = t.last_write_end_ms;
                        t.bytes_written += count;
                    }
                }
                written
            })?;
        }
        let ms = timeout(if upload { 100_000 } else { 5000 })?;
        if WinHttpSetTimeouts(raw, ms, ms, ms, ms) == 0
            || request
                .run(WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE, ms, |raw| {
                    WinHttpReceiveResponse(raw, ptr::null_mut())
                })
                .is_none()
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
        loop {
            let ms = timeout(5000)?;
            if WinHttpSetTimeouts(raw, ms, ms, ms, ms) == 0 {
                return None;
            }
            let read = request.run(WINHTTP_CALLBACK_STATUS_READ_COMPLETE, ms, |raw| {
                WinHttpReadData(
                    raw,
                    bytes.as_mut_ptr().cast(),
                    bytes.len() as u32,
                    ptr::null_mut(),
                )
            })?;
            if clock() >= deadline {
                return None;
            }
            if read == 0 {
                return Some(status);
            }
            if !read_body(status, bytes.get(..read)?) {
                return None;
            }
        }
    }
}
