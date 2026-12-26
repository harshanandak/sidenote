//! Hex stays a separate, unmodified process. No method starts or restarts it.
use crate::platform::CommandExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fmt, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime},
};

mod audio_retention;
pub use audio_retention::AudioRetention;

mod meeting_levels;
pub use meeting_levels::{LevelWarning, LevelsRead, LevelsSnapshot, MeetingLevelsReader};

pub const PROTOCOL: u64 = 6;
/// Hex's floating recording pill, which Sidenote's own recording UI replaces.
pub const RECORDING_INDICATOR: &str = "meetings.show_recording_indicator";
const LIMIT: usize = 1024 * 1024;
const STATUS_TIMEOUT: Duration = Duration::from_millis(750);
pub const CALL_TIMEOUT: Duration = Duration::from_secs(12);
const ANNOTATION_LIST_LIMIT: usize = 200;
#[cfg(windows)]
const POLL: Duration = Duration::from_millis(1500);

pub fn supports_protocol(version: &Value) -> bool {
    version.as_u64() == Some(PROTOCOL)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HexError {
    HexNotRunning,
    Unsupported(CompatibilityDetail),
    Timeout,
    Failed {
        code: Option<String>,
        stderr_summary: &'static str,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilityReason {
    ResponseVersion,
    #[serde(rename = "http_404")]
    Http404,
    ServerUnsupported,
    ServerUnknownCommand,
    ServerVersionMismatch,
    MeetingsSetupUnavailable,
    CommandUnavailable,
    CliMissing,
    FeatureInventory,
    RecordStartCapability,
    RecordStopCapability,
    StopResponseVersion,
    MeetingsCapabilityFalse,
    AudioRetentionUnavailable,
    NotesRequestUnavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CompatibilityDetail {
    pub reason: CompatibilityReason,
    expected_protocol: u64,
    reported_protocol: Option<u64>,
    app_version: Option<String>,
}

impl CompatibilityDetail {
    pub(crate) fn new(
        reason: CompatibilityReason,
        protocol: Option<u64>,
        version: Option<&str>,
    ) -> Self {
        Self {
            reason,
            expected_protocol: PROTOCOL,
            reported_protocol: protocol,
            app_version: version
                .filter(|_| matches!(protocol, Some(4 | PROTOCOL)))
                .filter(|v| v.len() <= 80 && semver::Version::parse(v).is_ok())
                .map(str::to_owned),
        }
    }

    fn from_reply(reason: CompatibilityReason, reply: &Value) -> HexError {
        let version = safe_label(&reply["app_version"]).filter(|_| reply["status"] == "status");
        HexError::Unsupported(Self::new(reason, reply["version"].as_u64(), version))
    }

    pub fn action_message(&self) -> &'static str {
        use CompatibilityReason::*;
        match self.reason {
            ResponseVersion | ServerVersionMismatch | StopResponseVersion => {
                "Hex uses an incompatible control protocol."
            }
            Http404 => "Hex does not expose its control API.",
            CliMissing | FeatureInventory => "Sidenote could not verify Hex commands.",
            MeetingsSetupUnavailable | MeetingsCapabilityFalse => "Meetings is unavailable in Hex.",
            AudioRetentionUnavailable => "Audio retention cannot be changed in Hex.",
            NotesRequestUnavailable => "Sidenote could not request meeting notes.",
            _ => "This Hex build does not support that.",
        }
    }

    pub fn message(&self) -> String {
        use CompatibilityReason::*;
        if matches!(
            self.reason,
            ResponseVersion | ServerVersionMismatch | StopResponseVersion
        ) {
            let build = self.app_version.as_deref().unwrap_or("unknown");
            let reported = self
                .reported_protocol
                .map_or_else(|| "unknown".into(), |n| n.to_string());
            return format!(
                "Hex control protocols do not match. Detected Hex build {build}, reported protocol {reported}. Sidenote supports protocol {}.",
                self.expected_protocol
            );
        }
        self.action_message().into()
    }
}

impl HexError {
    pub fn unsupported(reason: CompatibilityReason) -> Self {
        Self::Unsupported(CompatibilityDetail::new(reason, None, None))
    }
}

impl fmt::Display for HexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for HexError {}
pub type Result<T> = std::result::Result<T, HexError>;

#[derive(Debug, PartialEq, Eq)]
pub enum StartOutcome {
    Accepted,
    AcceptedConfirmed(String),
    Unchanged,
    Failed { kind: StartFailure, error: HexError },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartFailure {
    Busy,
    FeatureOff,
    Unavailable,
    OtherRefusal,
    ProtocolMismatch,
    Http(u16),
    Timeout,
    Malformed,
    Transport,
}

impl StartOutcome {
    pub fn stage(&self) -> &'static str {
        match self {
            Self::Accepted | Self::AcceptedConfirmed(_) => "command_accepted",
            Self::Unchanged => "command_unchanged",
            Self::Failed { kind, .. } => match kind {
                StartFailure::Busy => "command_refused:busy",
                StartFailure::FeatureOff => "command_refused:feature-off",
                StartFailure::Unavailable => "command_refused:unavailable",
                StartFailure::OtherRefusal => "command_refused:other",
                StartFailure::ProtocolMismatch => "command_failed:protocol_mismatch",
                StartFailure::Http(_) => "command_failed:http_status",
                StartFailure::Timeout => "command_failed:timeout",
                StartFailure::Malformed => "command_failed:malformed",
                StartFailure::Transport => "command_failed:transport",
            },
        }
    }

    pub fn reported_protocol(&self) -> Option<u64> {
        match self {
            Self::Accepted | Self::AcceptedConfirmed(_) | Self::Unchanged => Some(PROTOCOL),
            Self::Failed {
                error: HexError::Unsupported(detail),
                ..
            } => detail.reported_protocol,
            _ => None,
        }
    }
}

enum ControlReadError {
    Transport(HexError),
    Http(u16),
    Malformed(&'static str),
}

impl From<HexError> for ControlReadError {
    fn from(error: HexError) -> Self {
        Self::Transport(error)
    }
}

impl From<ControlReadError> for HexError {
    fn from(error: ControlReadError) -> Self {
        match error {
            ControlReadError::Transport(error) => error,
            ControlReadError::Http(404) => Self::unsupported(CompatibilityReason::Http404),
            ControlReadError::Http(504) => Self::Timeout,
            ControlReadError::Http(_) => failed("control HTTP error; body suppressed"),
            ControlReadError::Malformed(summary) => failed(summary),
        }
    }
}

fn failed(summary: &'static str) -> HexError {
    HexError::Failed {
        code: None,
        stderr_summary: summary,
    }
}
fn io_error(e: std::io::Error) -> HexError {
    match e.kind() {
        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound => {
            HexError::HexNotRunning
        }
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => HexError::Timeout,
        _ => failed("local transport failed; details suppressed"),
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnnotationState {
    Idle,
    Recording,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnnotationStage {
    Done,
    Failed,
    Cancelled,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AnnotationOutcome {
    pub bundle: PathBuf,
    pub stage: AnnotationStage,
}
/// Hex's `scrawl-capture` reply. `last` is the newest settled capture, which may be an older one.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AnnotationStatus {
    pub state: AnnotationState,
    pub bundle: Option<PathBuf>,
    pub elapsed_ms: Option<u64>,
    pub finishing: Vec<PathBuf>,
    pub last: Option<AnnotationOutcome>,
}
#[derive(Deserialize)]
pub struct Discovery {
    pub port: u16,
    pub token: String,
}
fn discovery() -> Result<Discovery> {
    let d: Discovery =
        serde_json::from_slice(&fs::read(hex_dir()?.join("local-api.json")).map_err(io_error)?)
            .map_err(|_| failed("invalid discovery; credential suppressed"))?;
    if d.port == 0 || d.token.is_empty() || !d.token.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(failed("invalid discovery; credential suppressed"));
    }
    Ok(d)
}
/// Privacy-filtered status for the headless listener. No model or title is retained.
pub(crate) fn listener_status() -> Result<Value> {
    let v = control_response(json!({"command":"status"}), STATUS_TIMEOUT)?;
    if v["status"] != "status" {
        return Err(failed("unexpected status reply"));
    }
    Ok(json!({
        "app_version": safe_label(&v["app_version"]), "protocol": v["version"].as_u64(),
        "meeting_state": known_state(&v["meeting"]["state"]),
        "capture_state": known_state(&v["capture"]["state"]),
        "capture_kind": v["capture"]["recording"].as_str().filter(|s| matches!(*s,"dictation"|"service")),
        "can_process": supports_protocol(&v["version"]) && v["capture"]["state"]=="idle" && v["model"]["preparing"].is_null(),
        "elapsed": v["meeting"]["elapsed_seconds"].as_u64(),
        "id": v["meeting"]["id"].as_str().filter(|id| !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit() || c == b'-')),
        "has_elapsed": !v["meeting"]["elapsed_seconds"].is_null(),
        "has_id": !v["meeting"]["id"].is_null()
    }))
}
fn known_state(value: &Value) -> &str {
    match value.as_str() {
        Some(
            s @ ("starting" | "recording" | "paused" | "stopping" | "finishing" | "idle"
            | "stopped" | "complete" | "finished" | "transcribing"),
        ) => s,
        _ => "unknown",
    }
}
fn safe_label(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        s.len() <= 80
            && !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    })
}

fn hex_dir() -> Result<PathBuf> {
    crate::core::meetings_dir()
        .parent()
        .map(PathBuf::from)
        .ok_or(HexError::HexNotRunning)
}
fn remaining(deadline: Instant) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or(HexError::Timeout)
}
// Each read uses the remaining total budget, so a trickling peer cannot extend the call forever.
fn line(
    reader: &mut BufReader<TcpStream>,
    deadline: Instant,
) -> std::result::Result<String, ControlReadError> {
    let mut bytes = Vec::new();
    loop {
        reader
            .get_ref()
            .set_read_timeout(Some(remaining(deadline)?))
            .map_err(io_error)?;
        let buffer = reader.fill_buf().map_err(io_error)?;
        if buffer.is_empty() {
            return Err(ControlReadError::Malformed("truncated HTTP framing"));
        }
        let end = buffer.iter().position(|c| *c == b'\n');
        let len = end.map_or(buffer.len(), |i| i + 1);
        if bytes.len() + len > 8192 {
            return Err(ControlReadError::Malformed("HTTP line too large"));
        }
        bytes.extend_from_slice(&buffer[..len]);
        reader.consume(len);
        if end.is_some() {
            break;
        }
    }
    String::from_utf8(bytes).map_err(|_| ControlReadError::Malformed("invalid HTTP framing"))
}
fn read_bytes(
    reader: &mut BufReader<TcpStream>,
    mut len: usize,
    deadline: Instant,
    out: &mut Vec<u8>,
    limit: usize,
) -> std::result::Result<(), ControlReadError> {
    if len > limit.saturating_sub(out.len()) {
        return Err(ControlReadError::Malformed("control reply too large"));
    }
    let mut buffer = [0; 8192];
    while len != 0 {
        reader
            .get_ref()
            .set_read_timeout(Some(remaining(deadline)?))
            .map_err(io_error)?;
        let n = reader
            .read(&mut buffer[..len.min(8192)])
            .map_err(io_error)?;
        if n == 0 {
            return Err(ControlReadError::Malformed("truncated control reply"));
        }
        out.extend_from_slice(&buffer[..n]);
        len -= n;
    }
    Ok(())
}
fn control(request: Value, timeout: Duration) -> Result<Value> {
    require_control_protocol(control_response(request, timeout)?)
}
fn require_control_protocol(response: Value) -> Result<Value> {
    if !supports_protocol(&response["version"]) {
        return Err(CompatibilityDetail::from_reply(
            CompatibilityReason::ResponseVersion,
            &response,
        ));
    }
    Ok(response)
}
fn control_response(request: Value, timeout: Duration) -> Result<Value> {
    let deadline = Instant::now() + timeout;
    let d = discovery()?;
    control_response_at(request, &d, deadline)
}
fn control_response_at(request: Value, d: &Discovery, deadline: Instant) -> Result<Value> {
    let response = read_control_reply(request, d, deadline, LIMIT)?;
    check_control_error(&response)?;
    Ok(response)
}

/// Read-only probe transport: any HTTP 200 JSON reply is returned unjudged so the caller grades
/// `status: error` replies itself. Only a 404 is told apart from other failures.
pub fn raw_control(
    d: &Discovery,
    request: Value,
    timeout: Duration,
    limit: usize,
) -> std::result::Result<Value, &'static str> {
    read_control_reply(request, d, Instant::now() + timeout, limit).map_err(|e| match e {
        ControlReadError::Http(404) => "control unavailable",
        _ => "control failed",
    })
}

fn read_control_reply(
    mut request: Value,
    d: &Discovery,
    deadline: Instant,
    limit: usize,
) -> std::result::Result<Value, ControlReadError> {
    use ControlReadError::Malformed;
    request["version"] = json!(PROTOCOL);
    let body = request.to_string();
    if body.len() > 64 * 1024 {
        return Err(failed("control request too large").into());
    }
    let response = read_http_reply(
        "POST",
        "/control",
        body.as_bytes(),
        d,
        deadline,
        limit,
        false,
    )?;
    if response.status != 200 {
        return Err(ControlReadError::Http(response.status));
    }
    serde_json::from_slice(&response.body)
        .map_err(|_| Malformed("invalid control JSON; body suppressed"))
}

struct HttpReply {
    status: u16,
    body: Vec<u8>,
}

fn read_http_reply(
    method: &str,
    path: &str,
    body: &[u8],
    d: &Discovery,
    deadline: Instant,
    limit: usize,
    error_body: bool,
) -> std::result::Result<HttpReply, ControlReadError> {
    use ControlReadError::Malformed;
    let addr: SocketAddr = ([127, 0, 0, 1], d.port).into();
    let mut socket = TcpStream::connect_timeout(&addr, remaining(deadline)?).map_err(io_error)?;
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n",
        d.port, d.token,
    );
    if !body.is_empty() {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    head.push_str("\r\n");
    let mut request = head.into_bytes();
    request.extend_from_slice(body);
    let mut pending = request.as_slice();
    while !pending.is_empty() {
        socket
            .set_write_timeout(Some(remaining(deadline)?))
            .map_err(io_error)?;
        let n = socket.write(pending).map_err(io_error)?;
        if n == 0 {
            return Err(failed("control request truncated").into());
        }
        pending = &pending[n..];
    }
    let mut reader = BufReader::new(socket);
    let first = line(&mut reader, deadline)?;
    let status: u16 = first
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or(Malformed("invalid HTTP status"))?;
    if status != 200 && !error_body {
        return Err(ControlReadError::Http(status));
    }
    let mut length = None;
    let mut chunked = false;
    let mut header_size = 0;
    loop {
        let h = line(&mut reader, deadline)?;
        header_size += h.len();
        if header_size > 32768 {
            return Err(Malformed("HTTP headers too large"));
        }
        if h == "\r\n" {
            break;
        }
        if let Some((key, value)) = h.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                length = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| Malformed("invalid content length"))?,
                );
            }
            if key.eq_ignore_ascii_case("transfer-encoding") {
                if !value.trim().eq_ignore_ascii_case("chunked") {
                    return Err(Malformed("unsupported HTTP encoding"));
                }
                chunked = true;
            }
        }
    }
    let mut bytes = Vec::new();
    if chunked {
        loop {
            let h = line(&mut reader, deadline)?;
            let size = usize::from_str_radix(h.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|_| Malformed("invalid chunk"))?;
            if size == 0 {
                break;
            }
            read_bytes(&mut reader, size, deadline, &mut bytes, limit)?;
            if line(&mut reader, deadline)? != "\r\n" {
                return Err(Malformed("invalid chunk ending"));
            }
        }
    } else if let Some(n) = length {
        read_bytes(&mut reader, n, deadline, &mut bytes, limit)?;
    } else {
        loop {
            reader
                .get_ref()
                .set_read_timeout(Some(remaining(deadline)?))
                .map_err(io_error)?;
            let mut buffer = [0; 8192];
            let n = reader.read(&mut buffer).map_err(io_error)?;
            if n == 0 {
                break;
            }
            if bytes.len() + n > limit {
                return Err(Malformed("control reply too large"));
            }
            bytes.extend_from_slice(&buffer[..n]);
        }
    }
    Ok(HttpReply {
        status,
        body: bytes,
    })
}

fn check_control_error(response: &Value) -> Result<()> {
    if response["status"] == "error" {
        if !supports_protocol(&response["version"]) {
            return Err(CompatibilityDetail::from_reply(
                CompatibilityReason::ResponseVersion,
                response,
            ));
        }
        let code = response["code"].as_str().unwrap_or("");
        return Err(match code {
            "not-running" => HexError::HexNotRunning,
            "unsupported" => {
                CompatibilityDetail::from_reply(CompatibilityReason::ServerUnsupported, response)
            }
            "unknown-command" => {
                CompatibilityDetail::from_reply(CompatibilityReason::ServerUnknownCommand, response)
            }
            "version-mismatch" => CompatibilityDetail::from_reply(
                CompatibilityReason::ServerVersionMismatch,
                response,
            ),
            "control-timeout" => HexError::Timeout,
            _ => HexError::Failed {
                code: match code {
                    "unknown-setting" | "read-only" | "invalid-value" | "shortcut-in-use"
                    | "feature-off" | "not-ready" | "busy" | "not-recording" | "failed"
                    | "internal" | "unavailable" | "meeting-mismatch" => Some(code.into()),
                    _ => None,
                },
                stderr_summary: "Hex refused the command; message and values suppressed",
            },
        });
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    Supported,
    Unsupported,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Feature {
    Status,
    RecordStart,
    RecordStop,
    ConfirmedStartId,
    RecorderScopedStop,
    LifecycleEvents,
    MeetingLevels,
    FinalPassProgress,
    AnnotateJson,
    DictationStop,
    DictationToggle,
    PasteLast,
    SettingsList,
    SettingsGet,
    SettingsSet,
    VocabularyList,
    VocabularyAdd,
    VocabularyRemove,
    ModelsList,
    ModelStatus,
    ModelUse,
    ModelInstall,
    WindowShow,
}
pub type Capabilities = BTreeMap<Feature, Support>;

/// Compatibility of a source pin, not a probe of the running binary. Only pass a
/// revision independently verified for the artifact in use, never a status field,
/// version string or CLI flag. Without that provenance these features are unknown.
pub fn native_capabilities(verified_source: Option<&str>) -> Capabilities {
    BTreeMap::from(crate::hex_dependency::NATIVE_FEATURES.map(|feature| {
        let support = crate::hex_dependency::native_support(verified_source, feature);
        (feature, support)
    }))
}

const FEATURES: [Feature; 17] = [
    Feature::Status,
    Feature::RecordStart,
    Feature::RecordStop,
    Feature::DictationStop,
    Feature::DictationToggle,
    Feature::PasteLast,
    Feature::SettingsList,
    Feature::SettingsGet,
    Feature::SettingsSet,
    Feature::VocabularyList,
    Feature::VocabularyAdd,
    Feature::VocabularyRemove,
    Feature::ModelsList,
    Feature::ModelStatus,
    Feature::ModelUse,
    Feature::ModelInstall,
    Feature::WindowShow,
];

#[derive(Clone, Deserialize, PartialEq)]
pub struct ModelState {
    pub id: Option<String>,
    pub name: Option<String>,
    pub language: Option<String>,
    pub installed: Option<bool>,
    pub preparing: Option<String>,
    pub downloaded_bytes: Option<u64>,
}
#[derive(Clone, Deserialize, PartialEq)]
pub struct Recording {
    pub id: Option<String>,
    pub title: Option<String>,
    pub since: Option<SystemTime>,
    pub elapsed_seconds: Option<u64>,
    /// When the recording started, in Unix epoch milliseconds, as a
    /// reporting Hex names it on every status poll (hex b78afe524, narrow
    /// port). Absent on older Hex status replies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
}
impl Recording {
    pub fn start_ms(&self) -> Option<i64> {
        let elapsed = self.since?.duration_since(std::time::UNIX_EPOCH).ok()?;
        i64::try_from(elapsed.as_millis()).ok()
    }
}

#[derive(Clone, PartialEq)]
pub struct EngineState {
    pub running: bool,
    pub version: String,
    pub protocol: u64,
    pub recording: Option<Recording>,
    pub meeting_state: String,
    pub dictating: Option<bool>,
    pub capture_state: String,
    pub model: ModelState,
    pub labs: Box<crate::hex_labs::Snapshot>,
}
#[derive(Clone, Deserialize)]
pub struct Setting {
    pub key: String,
    #[serde(
        default,
        rename = "name",
        alias = "label",
        alias = "title",
        alias = "display_name"
    )]
    pub display_name: Option<String>,
    pub value: Value,
    pub kind: String,
    pub writable: bool,
    #[serde(default)]
    pub choices: Vec<Value>,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub available: Option<bool>,
    #[serde(default)]
    pub secret: bool,
}
#[derive(Clone, Deserialize)]
pub struct VocabularyEntry {
    pub term: String,
    #[serde(default)]
    pub sounds_like: Vec<String>,
}
#[derive(Clone, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub languages: Vec<String>,
    pub size: String,
    pub installed: bool,
    pub selected: bool,
    #[serde(default)]
    pub streams: bool,
}
// Values returned to UI callers are never included in debug output.
macro_rules! private_debug {
    ($($t:ty),*) => { $(impl fmt::Debug for $t {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(concat!(stringify!($t), " { values redacted }"))
        }
    })* };
}
private_debug!(
    EngineState,
    Recording,
    ModelState,
    Setting,
    VocabularyEntry,
    ModelInfo
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// The one-time recording-indicator hide either wrote, found nothing to do, or skipped.
pub(crate) enum IndicatorHide {
    Wrote,
    AlreadyHidden,
    Skipped,
}

#[derive(PartialEq, Eq)]
struct ServerLease {
    port: u16,
    token_hash: blake3::Hash,
    pid: Option<u64>,
}

#[derive(Default)]
struct Cache {
    observed_at: Option<Instant>,
    lease: Option<ServerLease>,
    lease_seq: u64,
    generation: u64,
    version: String,
    cli: Option<PathBuf>,
    capabilities: Option<Capabilities>,
    reported: BTreeMap<String, bool>,
}
#[derive(Clone, Default)]
pub struct HexEngine {
    cache: Arc<Mutex<Cache>>,
}
pub type RecordStopResult = (Option<StatusSample>, Result<()>);

enum StopScope {
    Unscoped,
    OwnedPart,
    RestoredPart(i64),
    ObservedStart(Option<i64>),
}
pub type StatusSample = (Instant, Result<EngineState>);
type StatusObservation<'a> = Option<(&'a Discovery, Instant)>;

pub fn sample_status(read: impl FnOnce() -> Result<EngineState>) -> StatusSample {
    (Instant::now(), read())
}

impl HexEngine {
    pub fn new() -> Self {
        Self::default()
    }
    /// Opaque identity of the current Hex server lease. Zero means no lease observed yet.
    pub fn lease_seq(&self) -> u64 {
        self.cache.lock().map(|cache| cache.lease_seq).unwrap_or(0)
    }
    pub fn status(&self) -> Result<EngineState> {
        self.status_with_budget(STATUS_TIMEOUT)
    }
    /// An explicit user action may confirm state using the existing command budget.
    pub fn status_for_command(&self) -> Result<EngineState> {
        self.status_with_budget(CALL_TIMEOUT)
    }
    #[cfg(windows)]
    pub(crate) fn status_for_maintenance(&self) -> Result<EngineState> {
        let (v, endpoint, sent) = Self::status_reply(CALL_TIMEOUT)?;
        Self::validate_maintenance_status(&v)?;
        self.parse_status(v, Some((&endpoint, sent)))
    }

    #[cfg(test)]
    pub(crate) fn parse_maintenance_status(&self, v: Value) -> Result<EngineState> {
        Self::validate_maintenance_status(&v)?;
        self.parse_status(v, None)
    }

    #[cfg(any(windows, test))]
    fn validate_maintenance_status(v: &Value) -> Result<()> {
        if !v["meeting"]["state"].is_string()
            || !v["capture"]["state"].is_string()
            || !matches!(
                v.pointer("/model/preparing"),
                Some(Value::Null | Value::String(_))
            )
        {
            return Err(failed("incomplete maintenance status"));
        }
        Ok(())
    }

    fn status_reply(budget: Duration) -> Result<(Value, Discovery, Instant)> {
        let sent = Instant::now();
        let endpoint = discovery()?;
        let reply = require_control_protocol(control_response_at(
            json!({"command":"status"}),
            &endpoint,
            sent + budget,
        )?)?;
        Ok((reply, endpoint, sent))
    }
    fn status_with_budget(&self, budget: Duration) -> Result<EngineState> {
        let (v, endpoint, sent) = Self::status_reply(budget)?;
        self.parse_status(v, Some((&endpoint, sent)))
    }
    fn parse_status(&self, v: Value, observation: StatusObservation<'_>) -> Result<EngineState> {
        if v["status"] != "status" {
            return Err(failed("unexpected status reply"));
        }
        let version = v["app_version"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
            })
            .ok_or_else(|| failed("invalid app version"))?
            .to_owned();
        let model = serde_json::from_value(v["model"].clone())
            .map_err(|_| failed("invalid model state"))?;
        if let Some((endpoint, sent)) = observation {
            self.observe_capability_scope(&v, &version, endpoint, sent)?;
        }
        let meeting = &v["meeting"];
        let elapsed = meeting["elapsed_seconds"].as_u64();
        let recording = match meeting["state"].as_str() {
            Some("recording" | "starting") => Some(Recording {
                id: meeting["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned),
                title: meeting["title"].as_str().map(str::to_owned),
                since: elapsed.and_then(|s| SystemTime::now().checked_sub(Duration::from_secs(s))),
                elapsed_seconds: elapsed,
                started_at_ms: meeting["started_at_ms"].as_u64(),
            }),
            _ => None,
        };
        let capture_state = v["capture"]["state"]
            .as_str()
            .unwrap_or("unknown")
            .to_owned();
        let dictating = match (capture_state.as_str(), v["capture"]["recording"].as_str()) {
            ("recording", Some("dictation")) => Some(true),
            ("idle" | "transcribing", _) | ("recording", Some("service")) => Some(false),
            _ => None,
        };
        Ok(EngineState {
            labs: Box::new(crate::hex_labs::Snapshot::status(&v)),
            running: true,
            version,
            protocol: PROTOCOL,
            recording,
            meeting_state: meeting["state"].as_str().unwrap_or("unknown").into(),
            dictating,
            capture_state,
            model,
        })
    }

    fn observe_capability_scope(
        &self,
        reply: &Value,
        version: &str,
        endpoint: &Discovery,
        sent: Instant,
    ) -> Result<()> {
        let lease = ServerLease {
            port: endpoint.port,
            token_hash: blake3::hash(endpoint.token.as_bytes()),
            pid: reply["pid"].as_u64(),
        };
        let reported = reply["capabilities"]
            .as_object()
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| v.as_bool().map(|b| (k.clone(), b)))
                    .collect()
            })
            .unwrap_or_default();
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| failed("engine cache unavailable"))?;
        if cache.observed_at.is_some_and(|latest| sent < latest) {
            return Ok(());
        }
        if cache.version != version {
            cache.cli = Some(hex_dir()?.join("versions").join(version).join("hex.com"));
        }
        // The first lease seen is an observation, not a replacement.
        if cache.lease.as_ref().is_some_and(|old| *old != lease) {
            cache.lease_seq += 1;
        } else if cache.lease.is_none() {
            cache.lease_seq = 1;
        }
        if cache.lease.as_ref().is_some_and(|old| *old != lease)
            || cache.version != version
            || cache.reported != reported
        {
            cache.capabilities = None;
            cache.generation += 1;
            cache.version = version.to_owned();
            cache.reported = reported;
        }
        cache.lease = Some(lease);
        cache.observed_at = Some(sent);
        Ok(())
    }

    pub fn labs(&self) -> Result<crate::hex_labs::Snapshot> {
        let settings = lab_settings("labs");
        if let Ok(mut settings) = settings {
            for key in [
                "paste_with_shift",
                "share_dictation_shortcut",
                "keyboard_model_switching.enabled",
                "meetings.enabled",
                crate::hex_labs::LIVE_CHAPTERS_SETTING,
                "capture.enabled",
            ] {
                if let Ok(extra) = lab_settings(key) {
                    settings.extend(extra);
                }
            }
            let snapshot = crate::hex_labs::Snapshot::settings(&settings);
            if !snapshot.states.is_empty() {
                return Ok(snapshot);
            }
        }
        let cli = newest_cli()?;
        let text = hidden_help(&cli, &["labs", "list"], Instant::now() + CALL_TIMEOUT)?;
        let mut snapshot = crate::hex_labs::Snapshot::list(&text);
        if let Ok(state) = self.status() {
            for (id, value) in state.labs.states {
                snapshot.states.entry(id).or_insert(value);
            }
        }
        if snapshot.states.is_empty() {
            return Err(failed("Hex Labs state unavailable"));
        }
        Ok(snapshot)
    }
    /// Called only by the settings confirmation; never enable an unreviewed or unknown state.
    pub fn enable_lab(&self, id: &str) -> Result<()> {
        if !self.labs()?.can_enable(id) {
            return Err(failed("lab is not eligible to enable"));
        }
        // Refuse an offline write: the CLI otherwise edits saved settings even when Hex is closed.
        self.status()?;
        hidden_help(
            &newest_cli()?,
            &["labs", "on", id],
            Instant::now() + CALL_TIMEOUT,
        )?;
        if self.labs()?.state(id) != Some(true) {
            return Err(failed(
                "Hex did not confirm that the lab is on; refresh its state before trying again",
            ));
        }
        Ok(())
    }
    pub fn model_status(&self) -> Result<ModelState> {
        Ok(self.status()?.model)
    }

    /// The Meetings setup card, the profile Turn on action, and the automatic enable path
    /// call this through `enable_hex_meetings`. Never use `labs on meetings` on Windows.
    pub fn enable_meetings(&self) -> Result<(Instant, EngineState)> {
        let sent = Instant::now();
        let state = self.status()?;
        if state.labs.state("meetings") == Some(true) {
            return Ok((sent, state));
        }
        // The caller's check can be stale; never change settings during a recording.
        if state.recording.is_some() {
            return Err(failed("Finish recording, then turn on Meetings."));
        }
        if state.labs.state("meetings") != Some(false)
            || self.capabilities()?.get(&Feature::SettingsSet) != Some(&Support::Supported)
            || !crate::hex_labs::meetings_setting_can_enable(
                &self.settings_get("meetings.enabled")?,
            )
        {
            return Err(HexError::unsupported(
                CompatibilityReason::MeetingsSetupUnavailable,
            ));
        }
        self.settings_set("meetings.enabled", "true")?;
        let sent = Instant::now();
        let state = self.status()?;
        if state.labs.state("meetings") != Some(true) {
            return Err(failed(
                "Hex did not confirm that Meetings is on. Check again.",
            ));
        }
        Ok((sent, state))
    }
    /// Hides Hex's floating recording pill once per session, off the recording start path.
    /// Returns true only when this call wrote the setting off. Hex keeps the setting, so
    /// Sidenote never writes again once the persisted marker is set, and never overrides
    /// the owner turning the pill back on. Values are never logged.
    pub fn hide_recording_indicator(&self, caps: &Capabilities) -> Result<bool> {
        Ok(matches!(
            self.hide_indicator_state(caps)?,
            IndicatorHide::Wrote
        ))
    }
    pub(crate) fn hide_indicator_state(&self, caps: &Capabilities) -> Result<IndicatorHide> {
        if caps.get(&Feature::SettingsSet) != Some(&Support::Supported)
            || caps.get(&Feature::SettingsGet) != Some(&Support::Supported)
        {
            return Ok(IndicatorHide::Skipped);
        }
        if self.status()?.recording.is_some() {
            return Ok(IndicatorHide::Skipped);
        }
        let current: Vec<Setting> = match control(
            json!({"command":"settings-get","key":RECORDING_INDICATOR}),
            CALL_TIMEOUT,
        ) {
            Ok(v) => {
                if v["status"] != "settings" {
                    return Err(failed("unexpected control reply; values suppressed"));
                }
                decode(v, "settings")?
            }
            Err(HexError::Unsupported(_)) => return Ok(IndicatorHide::Skipped),
            Err(error) => return Err(error),
        };
        let Some(setting) = current
            .iter()
            .find(|setting| setting.key == RECORDING_INDICATOR)
        else {
            return Ok(IndicatorHide::Skipped);
        };
        if setting.value == Value::Bool(false) {
            return Ok(IndicatorHide::AlreadyHidden);
        }
        if !(setting.writable
            && setting.available != Some(false)
            && setting.value == Value::Bool(true))
        {
            return Ok(IndicatorHide::Skipped);
        }
        let reply = control(
            json!({"command":"settings-set","key":RECORDING_INDICATOR,"value":"false"}),
            CALL_TIMEOUT,
        )?;
        if reply["status"] != "done" {
            return Err(failed("unexpected control reply; values suppressed"));
        }
        Ok(IndicatorHide::Wrote)
    }
    /// Runs the one-time indicator hide in the background and persists the marker.
    /// The marker is set after a successful write or when the setting already reads off,
    /// and stays unset when the capability is unsupported or unknown so a later Hex may
    /// still support it. Never fails: any error only leaves the marker unset.
    pub fn ensure_recording_indicator_hidden(&self, root: &Path, caps: &Capabilities) -> bool {
        let mut config = match crate::core::Config::load_in(root) {
            Ok(config) => config,
            Err(_) => return false,
        };
        if config.hex_recording_indicator_hidden {
            return true;
        }
        if !matches!(
            self.hide_indicator_state(caps),
            Ok(IndicatorHide::Wrote | IndicatorHide::AlreadyHidden)
        ) {
            return false;
        }
        config.hex_recording_indicator_hidden = true;
        config.save(root).is_ok()
    }
    pub(crate) fn stop_forgotten(&self, id: &str) -> Result<()> {
        // Recheck immediately before the CLI call, including after a slow file read.
        let status = self.status()?;
        if crate::core::meeting_watch::recording_id(
            &status,
            &crate::core::meetings_dir(),
            self.confirmed_start_cached(),
        )
        .as_deref()
            != Some(id)
        {
            return Err(failed("recording changed before auto-stop"));
        }
        let cli = self
            .cache
            .lock()
            .map_err(|_| failed("engine cache unavailable"))?
            .cli
            .clone()
            .filter(|path| path.is_file())
            .ok_or_else(|| HexError::unsupported(CompatibilityReason::CliMissing))?;
        hidden_help(
            &cli,
            &["meetings", "stop", "--json"],
            Instant::now() + CALL_TIMEOUT,
        )?;
        Ok(())
    }
    pub fn capabilities(&self) -> Result<Capabilities> {
        self.status()?;
        let (generation, cli, reported, cached) = {
            let cache = self
                .cache
                .lock()
                .map_err(|_| failed("engine cache unavailable"))?;
            (
                cache.generation,
                cache.cli.clone(),
                cache.reported.clone(),
                cache.capabilities.clone(),
            )
        };
        if let Some(caps) = cached {
            return Ok(caps);
        }
        let cli = cli.ok_or_else(|| HexError::unsupported(CompatibilityReason::CliMissing))?;
        let deadline = Instant::now() + CALL_TIMEOUT;
        let mut helps = BTreeMap::new();
        for group in [
            "",
            "meetings",
            "dictation",
            "settings",
            "vocabulary",
            "model",
            "window",
        ] {
            let args: Vec<&str> = if group.is_empty() {
                vec!["--help"]
            } else {
                vec![group, "--help"]
            };
            let help = hidden_help(&cli, &args, deadline);
            helps.insert(group, help.ok());
        }
        let caps = Self::capabilities_from_help(&helps, &reported);
        let complete = FEATURES
            .iter()
            .all(|feature| caps[feature] != Support::Unknown);
        // Help reads can span a server replacement. Publish only if no status sample
        // observed one meanwhile; a later sample that sees a new lease clears the cache.
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| failed("engine cache unavailable"))?;
        if cache.generation != generation {
            return Err(failed("Hex capabilities changed while reading CLI help"));
        }
        if complete {
            cache.capabilities = Some(caps.clone());
        }
        Ok(caps)
    }

    fn capabilities_from_help(
        helps: &BTreeMap<&str, Option<String>>,
        reported: &BTreeMap<String, bool>,
    ) -> Capabilities {
        let mut caps = Capabilities::new();
        for (feature, group, word, capability) in [
            (Feature::RecordStart, "meetings", "record", Some("meetings")),
            (Feature::RecordStop, "meetings", "stop", Some("meetings")),
            (
                Feature::DictationStop,
                "dictation",
                "stop",
                Some("listener_control"),
            ),
            (
                Feature::DictationToggle,
                "dictation",
                "toggle",
                Some("listener_control"),
            ),
            (
                Feature::PasteLast,
                "",
                "paste-last",
                Some("listener_control"),
            ),
            (Feature::SettingsList, "settings", "list", None),
            (Feature::SettingsGet, "settings", "get", None),
            (Feature::SettingsSet, "settings", "set", None),
            (Feature::VocabularyList, "vocabulary", "list", None),
            (Feature::VocabularyAdd, "vocabulary", "add", None),
            (Feature::VocabularyRemove, "vocabulary", "remove", None),
            (Feature::ModelsList, "model", "list", None),
            (Feature::ModelUse, "model", "use", None),
            (Feature::ModelInstall, "model", "install", None),
            (Feature::WindowShow, "window", "show", None),
        ] {
            let support = if capability.is_some_and(|c| reported.get(c) == Some(&false)) {
                Support::Unsupported
            } else {
                match helps.get(group).and_then(Option::as_deref) {
                    Some(h)
                        if h.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                            .any(|w| w == word) =>
                    {
                        Support::Supported
                    }
                    Some(_) => Support::Unsupported,
                    None => Support::Unknown,
                }
            };
            caps.insert(feature, support);
        }
        caps.insert(Feature::Status, Support::Supported);
        caps.insert(Feature::ModelStatus, Support::Supported);
        // Status and help do not attest to a source revision.
        caps.extend(native_capabilities(None));
        caps
    }

    fn call(&self, feature: Feature, request: Value, expected: &str) -> Result<Value> {
        if feature == Feature::WindowShow && !crate::service::ui_allowed() {
            return Err(failed(crate::platform::UNAVAILABLE));
        }
        match self.capabilities()?.get(&feature) {
            Some(Support::Supported) => {}
            Some(Support::Unsupported) => {
                return Err(HexError::unsupported(
                    CompatibilityReason::CommandUnavailable,
                ));
            }
            _ => return Err(HexError::unsupported(CompatibilityReason::FeatureInventory)),
        }
        let v = control(request, CALL_TIMEOUT)?;
        if v["status"] != expected {
            return Err(failed("unexpected control reply; values suppressed"));
        }
        Ok(v)
    }
    fn change(&self, feature: Feature, request: Value) -> Result<()> {
        self.call(feature, request, "done").map(|_| ())
    }
    /// A Hex recording id is a short run of digits and dashes: never empty,
    /// path-like or overlong. These are the same rules Sidenote applies to
    /// status ids before they may name a meeting folder.
    pub fn valid_recording_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 100
            && id.bytes().any(|b| b.is_ascii_digit())
            && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
    }
    /// Whether cached capabilities confirm Start ids, without probing Hex.
    /// Unknown (never fetched) means legacy time inference.
    pub(crate) fn confirmed_start_cached(&self) -> bool {
        self.cache.lock().is_ok_and(|cache| {
            cache.capabilities.as_ref().is_some_and(|caps| {
                caps.get(&Feature::ConfirmedStartId) == Some(&Support::Supported)
            })
        })
    }
    /// Whether Hex confirms Start ids, reading CLI help once when no
    /// capabilities are cached yet. A failed read means legacy time inference.
    pub(crate) fn confirmed_start(&self) -> bool {
        let cached = self
            .cache
            .lock()
            .ok()
            .and_then(|cache| cache.capabilities.clone());
        cached
            .or_else(|| self.capabilities().ok())
            .is_some_and(|caps| caps.get(&Feature::ConfirmedStartId) == Some(&Support::Supported))
    }
    /// The recording Hex confirms in a Start reply. Only a new enough pin
    /// sends one (see `Feature::ConfirmedStartId`); the reply sent after 8 s
    /// without a confirmed recording has no id.
    fn confirmed_start_id(reply: &Value, cached: &Capabilities) -> Option<String> {
        if cached.get(&Feature::ConfirmedStartId) != Some(&Support::Supported) {
            return None;
        }
        reply["id"]
            .as_str()
            .filter(|id| Self::valid_recording_id(id))
            .map(str::to_owned)
    }
    pub fn record_start(&self, title: Option<&str>, cached: &Capabilities) -> StartOutcome {
        use {StartFailure as Failure, StartOutcome as Outcome};
        let mut v = json!({"command":"meeting-record"});
        if let Some(title) = title {
            v["title"] = json!(title);
        }
        if cached.get(&Feature::RecordStart) != Some(&Support::Supported) {
            return Outcome::Failed {
                kind: Failure::Unavailable,
                error: HexError::unsupported(CompatibilityReason::RecordStartCapability),
            };
        }
        let deadline = Instant::now() + CALL_TIMEOUT;
        let reply = match discovery()
            .map_err(ControlReadError::from)
            .and_then(|endpoint| read_control_reply(v, &endpoint, deadline, LIMIT))
        {
            Ok(reply) => reply,
            Err(error) => {
                let kind = match error {
                    ControlReadError::Http(504)
                    | ControlReadError::Transport(HexError::Timeout) => Failure::Timeout,
                    ControlReadError::Http(status) => Failure::Http(status),
                    ControlReadError::Malformed(_) => Failure::Malformed,
                    ControlReadError::Transport(_) => Failure::Transport,
                };
                return Outcome::Failed {
                    kind,
                    error: error.into(),
                };
            }
        };
        if !supports_protocol(&reply["version"]) {
            return Outcome::Failed {
                kind: Failure::ProtocolMismatch,
                error: CompatibilityDetail::from_reply(
                    CompatibilityReason::ResponseVersion,
                    &reply,
                ),
            };
        }
        if let Err(error) = check_control_error(&reply) {
            let kind = match (&error, reply["code"].as_str()) {
                (HexError::Timeout, _) => Failure::Timeout,
                (_, Some("version-mismatch")) => Failure::ProtocolMismatch,
                (_, Some("busy")) => Failure::Busy,
                (_, Some("feature-off")) => Failure::FeatureOff,
                (_, Some("unavailable" | "not-running")) => Failure::Unavailable,
                _ => Failure::OtherRefusal,
            };
            return Outcome::Failed { kind, error };
        }
        match (reply["status"].as_str(), reply["changed"].as_bool()) {
            (Some("done"), Some(true)) => match Self::confirmed_start_id(&reply, cached) {
                Some(id) => Outcome::AcceptedConfirmed(id),
                None => Outcome::Accepted,
            },
            (Some("done"), Some(false)) => Outcome::Unchanged,
            _ => Outcome::Failed {
                kind: Failure::Malformed,
                error: failed("unexpected start reply; values suppressed"),
            },
        }
    }
    pub fn record_stop(&self, expected_id: &str, cached: &Capabilities) -> RecordStopResult {
        self.stop_with_scope(expected_id, cached, StopScope::Unscoped)
    }

    pub fn record_stop_scoped(&self, expected_id: &str, cached: &Capabilities) -> RecordStopResult {
        self.stop_with_scope(expected_id, cached, StopScope::OwnedPart)
    }

    pub fn record_stop_restored(
        &self,
        expected_id: &str,
        cached: &Capabilities,
        started_ms: i64,
    ) -> RecordStopResult {
        self.stop_with_scope(expected_id, cached, StopScope::RestoredPart(started_ms))
    }

    pub fn record_stop_observed(
        &self,
        expected_id: &str,
        cached: &Capabilities,
        start_ms: Option<i64>,
    ) -> RecordStopResult {
        self.stop_with_scope(expected_id, cached, StopScope::ObservedStart(start_ms))
    }

    fn stop_with_scope(
        &self,
        expected_id: &str,
        cached: &Capabilities,
        scope: StopScope,
    ) -> RecordStopResult {
        let mut observed = None;
        let result = self.record_stop_checked(expected_id, cached, scope, &mut observed);
        (observed, result)
    }

    fn record_stop_checked(
        &self,
        expected_id: &str,
        cached: &Capabilities,
        scope: StopScope,
        observed: &mut Option<StatusSample>,
    ) -> Result<()> {
        let refused = |code: &str| HexError::Failed {
            code: Some(code.into()),
            stderr_summary: "Stop refused; values suppressed",
        };
        if cached.get(&Feature::RecordStop) != Some(&Support::Supported) {
            return Err(HexError::unsupported(
                CompatibilityReason::RecordStopCapability,
            ));
        }
        let lease_at = Instant::now();
        let deadline = lease_at + CALL_TIMEOUT;
        // Pin both calls to one server lease; never rediscover a replacement between them.
        let preflight_failed = || {
            refused(if matches!(scope, StopScope::RestoredPart(_)) {
                "stop-not-sent"
            } else {
                "stop-unconfirmed"
            })
        };
        let endpoint = discovery().map_err(|_| preflight_failed())?;
        let request = |request: Value| {
            let reply = control_response_at(request, &endpoint, deadline)?;
            if !supports_protocol(&reply["version"]) {
                return Err(CompatibilityDetail::from_reply(
                    CompatibilityReason::StopResponseVersion,
                    &reply,
                ));
            }
            Ok(reply)
        };
        let send_stop = |command: Value| {
            let reply = request(command).map_err(|error| match error {
                HexError::Unsupported(detail) => {
                    use CompatibilityReason::*;
                    match detail.reason {
                        ResponseVersion | StopResponseVersion | Http404 => {
                            refused("stop-unconfirmed")
                        }
                        ServerUnsupported
                        | ServerUnknownCommand
                        | ServerVersionMismatch
                        | MeetingsSetupUnavailable
                        | CommandUnavailable
                        | CliMissing
                        | FeatureInventory
                        | RecordStartCapability
                        | RecordStopCapability
                        | MeetingsCapabilityFalse
                        | AudioRetentionUnavailable
                        | NotesRequestUnavailable => HexError::Unsupported(detail),
                    }
                }
                other => other,
            })?;
            if reply["status"] != "done" {
                return Err(refused("stop-unconfirmed"));
            }
            if reply["changed"] == false {
                return Err(refused("not-recording"));
            }
            // Only an explicit `changed: true` proves this recording stopped.
            if reply["changed"] != true {
                return Err(refused("stop-unconfirmed"));
            }
            Ok(())
        };
        let scoped = !expected_id.is_empty()
            && cached.get(&Feature::RecorderScopedStop) == Some(&Support::Supported);
        let scoped_stop = || send_stop(json!({"command":"meeting-stop","id":expected_id}));
        if scoped && !matches!(scope, StopScope::RestoredPart(_)) {
            return scoped_stop();
        }
        let sent = Instant::now();
        let current = request(json!({"command":"status"})).map_err(|_| preflight_failed())?;
        let meeting = &current["meeting"];
        let refusal = match meeting["state"].as_str() {
            Some("idle" | "stopped" | "complete" | "finished") => Some("not-recording"),
            Some("transcribing") => Some("recording-changed"),
            Some("recording" | "starting") => (!meeting["id"].is_null()
                && meeting["id"].as_str() != Some(expected_id))
            .then_some("recording-changed"),
            _ => return Err(preflight_failed()),
        };
        let missing_id = meeting["id"].is_null();
        let unsupported = current["capabilities"]["meetings"] == false;
        let status = self
            .parse_status(current, Some((&endpoint, lease_at)))
            .map_err(|_| preflight_failed())?;
        let fresh_start = status.recording.as_ref().and_then(Recording::start_ms);
        let verified = match scope {
            StopScope::RestoredPart(saved) => {
                let start =
                    status
                        .recording
                        .as_ref()
                        .and_then(|recording| match recording.started_at_ms {
                            Some(ms) => i64::try_from(ms).ok(),
                            None => fresh_start,
                        });
                !expected_id.is_empty()
                    && !missing_id
                    && saved > 0
                    && start.is_some_and(|at| {
                        saved.abs_diff(at) <= crate::core::live::STOP_START_TOLERANCE_MS
                    })
            }
            _ if !missing_id => true,
            StopScope::Unscoped => true,
            StopScope::OwnedPart => fresh_start.is_some_and(|at| {
                crate::core::live::recording_matches(&crate::core::meetings_dir(), expected_id, at)
            }),
            StopScope::ObservedStart(start) => {
                start.zip(fresh_start).is_some_and(|(expected, fresh)| {
                    expected.abs_diff(fresh) <= crate::core::live::STOP_START_TOLERANCE_MS
                })
            }
        };
        *observed = Some((sent, Ok(status)));
        if let Some(code) = refusal.or((!verified).then_some("recording-changed")) {
            return Err(refused(code));
        }
        if unsupported {
            return Err(HexError::unsupported(
                CompatibilityReason::MeetingsCapabilityFalse,
            ));
        }
        if scoped {
            return scoped_stop();
        }
        // This is the legacy status-check fallback, not a recorder-enforced scoped Stop.
        send_stop(json!({"command":"meeting-stop"}))
    }
    pub fn dictation_stop(&self) -> Result<()> {
        self.change(
            Feature::DictationStop,
            json!({"command":"dictation","action":"stop"}),
        )
    }
    pub fn dictation_toggle(&self) -> Result<()> {
        self.change(
            Feature::DictationToggle,
            json!({"command":"dictation","action":"toggle"}),
        )
    }
    pub fn paste_last(&self) -> Result<()> {
        self.change(Feature::PasteLast, json!({"command":"paste-last"}))
    }
    pub fn settings_list(&self) -> Result<Vec<Setting>> {
        let v = self.call(
            Feature::SettingsList,
            json!({"command":"settings-get"}),
            "settings",
        )?;
        decode(v, "settings")
    }
    /// Bundle paths from Hex's own capture list, newest first. Only `bundle` is
    /// read; the reply's words, note and title never enter Sidenote here.
    pub fn annotation_bundles(&self) -> Result<Vec<PathBuf>> {
        let v = control(
            json!({"command":"scrawl-capture-list","limit":ANNOTATION_LIST_LIMIT}),
            STATUS_TIMEOUT,
        )?;
        bundles_from_list(v)
    }
    /// What Hex's screen annotation recorder is doing now.
    pub fn annotation_status(&self) -> Result<AnnotationStatus> {
        annotation_report(control(
            json!({"command":"scrawl-capture","action":"status"}),
            STATUS_TIMEOUT,
        )?)
    }
    /// Stops the running annotation. Hex answers the same way when nothing is recording.
    pub fn annotation_stop(&self) -> Result<AnnotationStatus> {
        annotation_report(control(
            json!({"command":"scrawl-capture","action":"stop"}),
            CALL_TIMEOUT,
        )?)
    }
    pub fn settings_get(&self, key: &str) -> Result<Vec<Setting>> {
        let v = self.call(
            Feature::SettingsGet,
            json!({"command":"settings-get","key":key}),
            "settings",
        )?;
        decode(v, "settings")
    }
    pub fn settings_set(&self, key: &str, value: &str) -> Result<()> {
        self.change(
            Feature::SettingsSet,
            json!({"command":"settings-set","key":key,"value":value}),
        )
    }
    pub fn vocabulary_list(&self) -> Result<Vec<VocabularyEntry>> {
        let v = self.call(
            Feature::VocabularyList,
            json!({"command":"vocabulary-list"}),
            "vocabulary",
        )?;
        decode(v, "entries")
    }
    pub fn vocabulary_add(&self, term: &str, sounds_like: &[&str]) -> Result<()> {
        self.change(
            Feature::VocabularyAdd,
            json!({"command":"vocabulary-add","term":term,"sounds_like":sounds_like}),
        )
    }
    pub fn vocabulary_remove(&self, term: &str) -> Result<()> {
        self.change(
            Feature::VocabularyRemove,
            json!({"command":"vocabulary-remove","term":term}),
        )
    }
    pub fn models_list(&self) -> Result<Vec<ModelInfo>> {
        let v = self.call(
            Feature::ModelsList,
            json!({"command":"model-list"}),
            "models",
        )?;
        decode(v, "models")
    }
    pub fn model_use(&self, model: &str) -> Result<()> {
        self.change(
            Feature::ModelUse,
            json!({"command":"model-use","model":model}),
        )
    }
    pub fn model_install(&self, model: &str) -> Result<()> {
        self.change(
            Feature::ModelInstall,
            json!({"command":"model-install","model":model}),
        )
    }
    pub fn open_models(&self) -> Result<()> {
        self.change(
            Feature::WindowShow,
            json!({"command":"window-show","pane":"models"}),
        )
    }
    pub fn watch(&self) -> Result<StatusWatcher> {
        StatusWatcher::start(self.clone())
    }
}
fn decode<T: serde::de::DeserializeOwned>(v: Value, field: &str) -> Result<T> {
    serde_json::from_value(v[field].clone())
        .map_err(|_| failed("invalid control data; values suppressed"))
}
fn bundles_from_list(v: Value) -> Result<Vec<PathBuf>> {
    #[derive(Deserialize)]
    struct Row {
        bundle: PathBuf,
    }
    if v["status"] != "scrawl-captures" {
        return Err(failed("unexpected control reply; values suppressed"));
    }
    let rows: Vec<Row> = decode(v, "captures")?;
    Ok(rows.into_iter().map(|row| row.bundle).collect())
}
fn annotation_report(v: Value) -> Result<AnnotationStatus> {
    let nullable = ["bundle", "elapsed_ms", "last"];
    if v["status"] != "scrawl-capture" || nullable.iter().any(|key| v.get(key).is_none()) {
        return Err(failed("unexpected control reply; values suppressed"));
    }
    let status: AnnotationStatus =
        serde_json::from_value(v).map_err(|_| failed("invalid control data; values suppressed"))?;
    if status.state == AnnotationState::Recording
        && (status.bundle.is_none() || status.elapsed_ms.is_none())
    {
        return Err(failed("incomplete control data; values suppressed"));
    }
    Ok(status)
}
fn lab_settings(key: &str) -> Result<Vec<Setting>> {
    if let Ok(v) = control(json!({"command":"settings-get", "key":key}), STATUS_TIMEOUT)
        && let Ok(settings) = decode(v, "settings")
    {
        return Ok(settings);
    }
    let text = hidden_help(
        &newest_cli()?,
        &["settings", "get", key, "--json"],
        Instant::now() + CALL_TIMEOUT,
    )?;
    let value = serde_json::from_str(&text).map_err(|_| failed("invalid Labs settings JSON"))?;
    decode(value, "settings")
}
#[cfg(windows)]
fn newest_cli() -> Result<PathBuf> {
    fs::read_dir(hex_dir()?.join("versions"))
        .map_err(io_error)?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path().join("hex.com");
            if !path.is_file() {
                return None;
            }
            Some((entry.metadata().ok()?.modified().ok()?, path))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
        .ok_or(HexError::HexNotRunning)
}
fn hidden_help(path: &Path, args: &[&str], deadline: Instant) -> Result<String> {
    hidden_help_in(&hex_dir()?, path, args, deadline, LIMIT)
}
/// Runs a Hex CLI help read; a `gpu-draw.pending` marker in `dir` blocks the launch.
pub fn hidden_help_in(
    dir: &Path,
    path: &Path,
    args: &[&str],
    deadline: Instant,
    limit: usize,
) -> Result<String> {
    crate::platform::require_process_support().map_err(|_| failed(crate::platform::UNAVAILABLE))?;
    remaining(deadline)?;
    if dir.join("gpu-draw.pending").exists() {
        return Err(failed("Hex maintenance pending; CLI not launched"));
    }
    let mut child = crate::platform::worker_command(path)
        .map_err(io_error)?
        .args(args)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(io_error)?;
    let job = match crate::platform::ProcessJob::attach(&child) {
        Ok(job) => job,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed("cannot contain hidden help process"));
        }
    };
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| failed("missing help output"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| failed("missing help errors"))?;
    let out = thread::spawn(move || {
        let mut b = Vec::new();
        let r = stdout.take((limit + 1) as u64).read_to_end(&mut b);
        (r, b)
    });
    let err = thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.take((limit + 1) as u64).read_to_end(&mut b);
    });
    let result = loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => break Ok(()),
            Ok(Some(_)) => break Err(failed("CLI help failed; stderr suppressed")),
            Err(_) => break Err(failed("CLI help wait failed")),
            Ok(None) => (),
        }
        if remaining(deadline).is_err() {
            break Err(HexError::Timeout);
        }
        thread::sleep(Duration::from_millis(5));
    };
    drop(job);
    let _ = child.kill();
    let _ = child.wait();
    let _ = err.join();
    let (read, b) = out.join().map_err(|_| failed("help reader failed"))?;
    result?;
    read.map_err(io_error)?;
    if b.len() > limit {
        return Err(failed("CLI help too large"));
    }
    String::from_utf8(b).map_err(|_| failed("invalid help encoding"))
}

#[cfg(windows)]
mod watcher {
    use super::*;
    use std::{sync::mpsc, thread::JoinHandle};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_FAILED, WAIT_OBJECT_0},
        System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
    };
    struct Event(HANDLE);
    // Windows event handles support waiting/signaling from any thread; this object owns the handle.
    unsafe impl Send for Event {}
    unsafe impl Sync for Event {}
    impl Event {
        fn new(name: Option<&str>) -> Result<Self> {
            let name: Option<Vec<u16>> = name.map(|s| s.encode_utf16().chain(Some(0)).collect());
            let handle = unsafe {
                CreateEventW(
                    std::ptr::null(),
                    0,
                    0,
                    name.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                )
            };
            if handle.is_null() {
                Err(failed("event handle unavailable"))
            } else {
                Ok(Self(handle))
            }
        }
        fn raw(&self) -> HANDLE {
            self.0
        }
        fn signal(&self) {
            unsafe {
                SetEvent(self.0);
            }
        }
    }
    impl Drop for Event {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    const EVENT_NAME: &str = "Local\\HexMeetingsEngineChanged";
    /// Called by the existing SSE listener. No second /meetings/events subscription is opened.
    pub(crate) fn meeting_event() {
        if let Ok(event) = Event::new(Some(EVENT_NAME)) {
            event.signal();
        }
    }
    enum WatchCommand {
        Visible(bool),
        Stop,
    }
    pub struct StatusWatcher {
        pub updates: mpsc::Receiver<StatusSample>,
        commands: mpsc::Sender<WatchCommand>,
        wake: Arc<Event>,
        thread: Option<JoinHandle<()>>,
    }
    impl StatusWatcher {
        pub(super) fn start(engine: HexEngine) -> Result<Self> {
            let wake = Arc::new(Event::new(None)?);
            let shared = Event::new(Some(EVENT_NAME))?;
            let (commands, input) = mpsc::channel();
            let (output, updates) = mpsc::sync_channel(1);
            let worker_wake = wake.clone();
            let thread = thread::Builder::new()
                .name("hex-status".into())
                .spawn(move || {
                    let mut visible = false;
                    loop {
                        let handles = [worker_wake.raw(), shared.raw()];
                        let result = unsafe {
                            WaitForMultipleObjects(
                                if visible { 2 } else { 1 },
                                handles.as_ptr(),
                                0,
                                if visible {
                                    POLL.as_millis() as u32
                                } else {
                                    INFINITE
                                },
                            )
                        };
                        if result == WAIT_FAILED {
                            let _ = output.try_send(sample_status(|| {
                                Err(failed("status watcher wait failed"))
                            }));
                            return;
                        }
                        let mut refresh = result != WAIT_OBJECT_0;
                        for command in input.try_iter() {
                            match command {
                                WatchCommand::Stop => return,
                                WatchCommand::Visible(v) => {
                                    refresh |= v && !visible;
                                    visible = v;
                                }
                            }
                        }
                        if visible
                            && refresh
                            && let Err(mpsc::TrySendError::Disconnected(_)) =
                                output.try_send(sample_status(|| engine.status()))
                        {
                            return;
                        }
                    }
                })
                .map_err(|_| failed("cannot start status watcher"))?;
            Ok(Self {
                updates,
                commands,
                wake,
                thread: Some(thread),
            })
        }
        pub fn set_visible(&self, visible: bool) {
            let _ = self.commands.send(WatchCommand::Visible(visible));
            self.wake.signal();
        }
    }
    impl Drop for StatusWatcher {
        fn drop(&mut self) {
            let _ = self.commands.send(WatchCommand::Stop);
            self.wake.signal();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}
#[cfg(windows)]
pub use watcher::StatusWatcher;
#[cfg(windows)]
pub(crate) use watcher::meeting_event;
/// Read-only diagnostics. Counts and state only; never serializes a complete control response.
pub fn run_status() -> i32 {
    let engine = HexEngine::new();
    let result = (|| -> Result<()> {
        let mut timings = Vec::new();
        let mut state = None;
        for _ in 0..10 {
            let start = Instant::now();
            state = Some(engine.status()?);
            timings.push(start.elapsed().as_micros());
        }
        let s = state.ok_or_else(|| failed("no status"))?;
        println!(
            "Hex running={} version={} protocol={} meeting={} dictating={:?} model={} recording_details=redacted",
            s.running,
            s.version,
            s.protocol,
            s.meeting_state,
            s.dictating,
            s.model.id.as_deref().unwrap_or("unknown")
        );
        println!(
            "status_us min={} max={} mean={}",
            timings.iter().min().unwrap_or(&0),
            timings.iter().max().unwrap_or(&0),
            timings.iter().sum::<u128>() / timings.len() as u128
        );
        let caps = engine.capabilities()?;
        for f in FEATURES {
            println!("{f:?}: {:?}", caps.get(&f).unwrap_or(&Support::Unknown));
        }
        println!(
            "settings_count={} settings_meetings_count={} vocabulary_count={} models_count={} model_status_installed={:?}; values suppressed",
            engine.settings_list()?.len(),
            engine.settings_get("meetings")?.len(),
            engine.vocabulary_list()?.len(),
            engine.models_list()?.len(),
            engine.model_status()?.installed
        );
        if std::env::args().any(|a| a == "--watch-visible" || a == "--watch-hidden") {
            let watcher = engine.watch()?;
            let visible = std::env::args().any(|a| a == "--watch-visible");
            watcher.set_visible(visible);
            println!("watcher visible={visible}; sampling 20 seconds");
            let start = Instant::now();
            let mut updates = 0;
            while start.elapsed() < Duration::from_secs(20) {
                if let Ok(update) = watcher.updates.recv_timeout(Duration::from_millis(500)) {
                    update.1?;
                    updates += 1;
                }
            }
            println!("watcher updates={updates}");
        }
        Ok(())
    })();
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn meeting_event() {}
#[cfg(not(windows))]
pub struct StatusWatcher {
    pub updates: std::sync::mpsc::Receiver<StatusSample>,
}
#[cfg(not(windows))]
impl StatusWatcher {
    pub fn set_visible(&self, _visible: bool) {}
    fn start(_engine: HexEngine) -> Result<Self> {
        Err(failed(crate::platform::UNAVAILABLE))
    }
}

#[cfg(not(windows))]
fn newest_cli() -> Result<PathBuf> {
    Err(failed(crate::platform::UNAVAILABLE))
}

#[cfg(test)]
mod maintenance_tests;

#[cfg(test)]
mod compatibility_tests;

#[cfg(test)]
mod indicator_tests;

#[cfg(test)]
mod start_tests;

#[cfg(test)]
mod meeting_levels_tests;

#[cfg(test)]
mod annotation_report_tests {
    use super::*;

    fn reply(state: &str) -> Value {
        json!({"version": PROTOCOL, "status": "scrawl-capture", "changed": false, "state": state,
            "bundle": "/synthetic/5-a.hexannotation", "elapsed_ms": 42_000,
            "finishing": ["/synthetic/4-b.hexannotation"],
            "last": {"bundle": "/synthetic/3-c.hexannotation", "stage": "cancelled",
                     "words": null, "gaps": null}})
    }

    #[test]
    fn a_full_reply_is_read() {
        let status = annotation_report(reply("recording")).unwrap();
        assert_eq!(status.state, AnnotationState::Recording);
        assert_eq!(status.elapsed_ms, Some(42_000));
        assert_eq!(status.finishing.len(), 1);
        assert_eq!(status.last.unwrap().stage, AnnotationStage::Cancelled);
        let mut idle = reply("idle");
        for key in ["bundle", "elapsed_ms", "last"] {
            idle[key] = Value::Null;
        }
        assert_eq!(annotation_report(idle).unwrap().last, None);
    }

    #[test]
    fn an_unknown_state_or_a_missing_field_is_a_failed_reply() {
        assert!(annotation_report(reply("paused")).is_err());
        for key in [
            "status",
            "state",
            "bundle",
            "elapsed_ms",
            "finishing",
            "last",
        ] {
            let mut missing = reply("recording");
            missing.as_object_mut().unwrap().remove(key);
            assert!(annotation_report(missing).is_err(), "{key}");
        }
        for key in ["bundle", "elapsed_ms"] {
            let mut empty = reply("recording");
            empty[key] = Value::Null;
            assert!(annotation_report(empty).is_err(), "{key}");
        }
        let mut stage = reply("idle");
        stage["last"]["stage"] = json!("writing");
        assert!(annotation_report(stage).is_err());
    }
}
