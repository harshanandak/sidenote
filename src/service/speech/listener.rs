use crate::mcp::access;
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use std::{ffi::OsString, io, path::PathBuf, sync::Arc, time::Duration};

const BODY_TIMEOUT: Duration = Duration::from_secs(90);
const PROCESS_TIMEOUT: Duration = Duration::from_secs(5);
const BODY_LIMIT: usize = 10_000_000;
/// The packaged unit always sets this, and leaves it empty when the operator chose no name.
const HOST_SETTING: &str = "SIDENOTE_SPEECH_HOST";

fn reject(status: StatusCode) -> Response {
    (status, "SPEECH_REQUEST_REJECTED").into_response()
}
pub(super) async fn authorize(
    root: Arc<PathBuf>,
    hosts: Arc<Vec<String>>,
    slots: Arc<tokio::sync::Semaphore>,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    let Ok(_slot) = slots.try_acquire_owned() else {
        return reject(StatusCode::SERVICE_UNAVAILABLE);
    };
    if request.headers().contains_key("origin")
        || request.uri().query().is_some()
        || request.headers().get_all("host").iter().count() != 1
        || !request
            .headers()
            .get("host")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|host| hosts.iter().any(|allowed| allowed == host))
    {
        return reject(StatusCode::FORBIDDEN);
    }
    if request.headers().get_all("authorization").iter().count() != 1 {
        return reject(StatusCode::UNAUTHORIZED);
    }
    let grant = request
        .headers()
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .and_then(|b| access::authenticate_speech(&root, b).ok());
    let Some(grant) = grant else {
        return reject(StatusCode::UNAUTHORIZED);
    };
    let Ok(identity) = serde_json::to_vec(&grant) else {
        return reject(StatusCode::UNAUTHORIZED);
    };
    request.extensions_mut().insert(grant.clone());
    request
        .extensions_mut()
        .insert(super::routes::Owner(crate::core::speech_sessions::digest(
            &identity,
        )));
    if request
        .headers()
        .get("content-length")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.parse::<u64>().ok())
        .is_some_and(|n| n > BODY_LIMIT as u64)
    {
        return reject(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let upload = request.method() == axum::http::Method::PUT
        && request
            .extensions()
            .get::<axum::extract::MatchedPath>()
            .is_some_and(|path| path.as_str() == super::routes::PIECE_PATH);
    if upload && let Some(connection) = request.extensions().get::<super::events::Connection>() {
        connection.upload(BODY_TIMEOUT + PROCESS_TIMEOUT);
    }
    let (parts, body) = request.into_parts();
    let handled = handle_body(body, |bytes| {
        next.run(Request::from_parts(parts, Body::from(bytes)))
    });
    let result = if upload {
        handled.await
    } else {
        tokio::time::timeout(PROCESS_TIMEOUT, handled)
            .await
            .unwrap_or(Err(StatusCode::GATEWAY_TIMEOUT))
    };
    if access::check(&root, &grant).is_err() {
        return reject(StatusCode::UNAUTHORIZED);
    }
    result.unwrap_or_else(reject)
}

async fn handle_body<T, F: Future<Output = T>>(
    mut body: Body,
    process: impl FnOnce(Vec<u8>) -> F,
) -> Result<T, StatusCode> {
    use hyper::body::Body as _;
    use tokio::time::{Instant, timeout, timeout_at};

    let total = Instant::now() + BODY_TIMEOUT;
    let stall = Duration::from_secs(10);
    let mut idle = Instant::now() + stall;
    let mut bytes = Vec::new();
    loop {
        let limit = total.min(idle);
        if Instant::now() >= limit {
            return Err(StatusCode::GATEWAY_TIMEOUT);
        }
        let next = std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx));
        let Some(frame) = timeout_at(limit, next)
            .await
            .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
        else {
            break;
        };
        let frame = frame.map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
        if let Ok(data) = frame.into_data()
            && !data.is_empty()
        {
            if data.len() > BODY_LIMIT - bytes.len() {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            bytes.extend_from_slice(&data);
            idle = Instant::now() + stall;
        }
    }
    timeout(PROCESS_TIMEOUT, process(bytes))
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)
}

fn argument(name: &str) -> io::Result<Option<OsString>> {
    #[cfg(all(test, feature = "asr-runtime"))]
    if super::proofs::active() {
        return Ok(match name {
            "--speech-port" => Some("0".into()),
            "--runtime-library" => std::env::var_os("SIDENOTE_L4_RUNTIME"),
            _ => None,
        });
    }
    let args: Vec<_> = std::env::args_os().collect();
    let positions: Vec<_> = args
        .iter()
        .enumerate()
        .filter(|(_, a)| *a == name)
        .collect();
    match positions.as_slice() {
        [] => Ok(None),
        [(index, _)] => args
            .get(index + 1)
            .cloned()
            .map(Some)
            .ok_or_else(|| io::ErrorKind::InvalidInput.into()),
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}
/// The error names the source but never repeats the value, because it goes to the journal.
fn tailnet_name(source: &str, name: OsString) -> io::Result<String> {
    name.into_string()
        .ok()
        .filter(|name| {
            name.len() <= 253
                && name.ends_with(".ts.net")
                && name.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                })
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "SPEECH_HOST_INVALID: {source} must be one lowercase name ending in .ts.net, \
                     without https://, a port or a final dot"
                ),
            )
        })
}
/// Both sources are checked even when both are set. The flag then wins.
fn allowed_host(flag: Option<OsString>, setting: Option<OsString>) -> io::Result<Option<String>> {
    let flag = flag
        .map(|name| tailnet_name("--speech-host", name))
        .transpose()?;
    let setting = setting
        .filter(|name| !name.is_empty())
        .map(|name| tailnet_name(HOST_SETTING, name))
        .transpose()?;
    Ok(flag.or(setting))
}
fn speech_host() -> io::Result<Option<String>> {
    allowed_host(argument("--speech-host")?, std::env::var_os(HOST_SETTING))
}
pub(super) fn runtime_library() -> io::Result<PathBuf> {
    Ok(argument("--runtime-library")?
        .map(PathBuf::from)
        .unwrap_or(std::env::current_exe()?.with_file_name(crate::platform::asr_library_name())))
}
#[cfg(feature = "asr-runtime")]
#[derive(Default)]
struct RuntimeProbe {
    ready: bool,
    failure: Option<(std::time::Instant, bool)>,
}

#[cfg(feature = "asr-runtime")]
impl RuntimeProbe {
    fn status(
        &mut self,
        now: std::time::Instant,
        verify: impl FnOnce() -> bool,
        missing: impl FnOnce() -> bool,
    ) -> (&'static str, Option<&'static str>) {
        if self.ready {
            return ("ready", None);
        }
        let needs_download = match self.failure {
            Some((at, absent)) if now.duration_since(at) < std::time::Duration::from_secs(30) => {
                absent
            }
            _ => {
                if verify() {
                    self.ready = true;
                    return ("ready", None);
                }
                let absent = missing();
                self.failure = Some((now, absent));
                absent
            }
        };
        if needs_download {
            ("needs-download", Some("runtime-needs-download"))
        } else {
            ("unavailable", Some("runtime-refused"))
        }
    }
}

/// Lazy: probing verifies the pinned file but never loads the runtime.
/// Loading happens only when IndicConformer or Anuvani LID actually runs.
///
/// `language_detection_model` is separate from `models`, which released apps hash into their
/// upload folder. An unreadable model counts as missing, so a one-language host stays up.
pub(super) fn runtime_probe() -> io::Result<serde_json::Value> {
    let library = runtime_library()?;
    #[cfg(feature = "asr-runtime")]
    let (state, reason, loaded) = {
        static PROBE: std::sync::LazyLock<std::sync::Mutex<RuntimeProbe>> =
            std::sync::LazyLock::new(Default::default);
        let (state, reason) = PROBE.lock().unwrap_or_else(|e| e.into_inner()).status(
            std::time::Instant::now(),
            || crate::core::asr::runtime_file_ok(&library),
            || crate::core::asr::runtime_needs_download(&library),
        );
        (state, reason, crate::core::asr::runtime_loaded())
    };
    #[cfg(not(feature = "asr-runtime"))]
    let (state, reason, loaded) = {
        let _ = library;
        ("unavailable", Some("built-without-asr-runtime"), false)
    };
    #[cfg(all(feature = "asr-runtime", target_os = "linux"))]
    let version = crate::core::asr::runtime_version();
    #[cfg(not(all(feature = "asr-runtime", target_os = "linux")))]
    let version = None::<&str>;
    let store = crate::core::model_catalog::ModelStore::default();
    let mut languages = Vec::new();
    let mut models = Vec::new();
    if state == "ready" && store.installed_paths("silero-vad")?.is_some() {
        for language in ["hi", "te"] {
            let id = format!("indicconformer-{language}-ctc");
            if store.installed_paths(&id)?.is_some() {
                languages.push(language);
                models.push(json!({"id":id,"sha256":crate::core::model_catalog::model(&id)?.files[0].sha256}));
            }
        }
    }
    let language_detection_model = store
        .installed_paths("anuvani-lid-int8")
        .is_ok_and(|paths| paths.is_some());
    Ok(
        json!({"state":state,"reason":reason,"loaded":loaded,"runtime_version":version,"languages":languages,"models":models,"language_detection_model":language_detection_model}),
    )
}
pub(super) fn bind() -> io::Result<(tokio::net::TcpListener, Router)> {
    let port = argument("--speech-port")?
        .map(|v| v.to_string_lossy().parse::<u16>())
        .transpose()
        .map_err(|_| io::ErrorKind::InvalidInput)?
        .unwrap_or(6792);
    let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))?;
    socket.set_nonblocking(true)?;
    let address = socket.local_addr()?;
    let mut hosts = vec![address.to_string()];
    if let Some(host) = speech_host().inspect_err(|error| eprintln!("{error}"))? {
        hosts.extend([format!("{host}:443"), host]);
    }
    let host = json!({"api":1,"role":"server","asr":runtime_probe()?,
        "limits":{"max_piece_bytes":BODY_LIMIT},"speech_jobs":true,"session_retirement":true});
    let hosts = Arc::new(hosts);
    let root = Arc::new(crate::core::state_dir());
    let slots = Arc::new(tokio::sync::Semaphore::new(8));
    let router = Router::new()
        .merge(super::routes::router(root.join("local/speech")))
        .route(
            "/v1/host",
            get(move || {
                let mut host = host.clone();
                async move {
                    match super::events::host() {
                        Ok(status) => {
                            host["queue"] = status["queue"].clone();
                            host["asr"] = status["asr"].clone();
                        }
                        Err(_) => return reject(StatusCode::SERVICE_UNAVAILABLE),
                    }
                    let body = host.to_string();
                    (
                        [
                            ("content-type", "application/json"),
                            ("cache-control", "no-store"),
                        ],
                        body,
                    )
                        .into_response()
                }
            }),
        )
        .layer(middleware::from_fn(move |request, next| {
            authorize(root.clone(), hosts.clone(), slots.clone(), request, next)
        }));
    crate::core::store_io::write(
        &crate::core::state_dir().join("local/speech/endpoint.json"),
        &json!({"address":address.to_string()}),
    )?;
    Ok((tokio::net::TcpListener::from_std(socket)?, router))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;
    const NAME: &str = "box.tail-test.ts.net";

    #[cfg(feature = "asr-runtime")]
    #[test]
    fn failed_runtime_probe_retries_after_install_and_caches_success() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        for missing in [true, false] {
            let mut probe = RuntimeProbe::default();
            let failed = probe.status(now, || false, || missing);
            assert_eq!(
                failed.0,
                if missing {
                    "needs-download"
                } else {
                    "unavailable"
                }
            );
            assert_eq!(
                probe.status(now + Duration::from_secs(1), || panic!(), || panic!()),
                failed
            );
            assert_eq!(
                probe.status(now + Duration::from_secs(30), || true, || panic!()),
                ("ready", None)
            );
            assert_eq!(
                probe.status(now + Duration::from_secs(90), || panic!(), || panic!()),
                ("ready", None)
            );
        }
    }

    fn allowed(flag: Option<&str>, setting: Option<&str>) -> io::Result<Option<String>> {
        allowed_host(flag.map(OsString::from), setting.map(OsString::from))
    }

    #[test]
    fn the_name_comes_from_the_flag_or_the_setting_and_the_flag_wins() {
        let other = "other.tail-test.ts.net";
        for (flag, setting, expected) in [
            (None, None, None),
            (None, Some(""), None),
            (None, Some(NAME), Some(NAME)),
            (Some(NAME), None, Some(NAME)),
            (Some(NAME), Some(""), Some(NAME)),
            (Some(NAME), Some(other), Some(NAME)),
        ] {
            assert_eq!(allowed(flag, setting).unwrap().as_deref(), expected);
        }
    }

    #[test]
    fn both_sources_refuse_the_same_names() {
        let long_label = format!("{}.ts.net", "a".repeat(64));
        let long_name = format!("{}ts.net", "a.".repeat(124));
        assert_eq!(long_name.len(), 254);
        for name in [
            "box.example.com",
            "https://box.tail-test.ts.net",
            "box.tail-test.ts.net:443",
            "box.tail-test.ts.net.",
            "Box.tail-test.ts.net",
            "box..ts.net",
            ".ts.net",
            "-box.ts.net",
            "box-.ts.net",
            "box.ts.net --mcp-port 1",
            "--mcp-port box.ts.net",
            "$(id).ts.net",
            "box\n.ts.net",
            " box.ts.net",
            long_label.as_str(),
            long_name.as_str(),
        ] {
            for (source, result) in [
                ("--speech-host", allowed(Some(name), None)),
                (HOST_SETTING, allowed(None, Some(name))),
                (HOST_SETTING, allowed(Some(NAME), Some(name))),
                ("--speech-host", allowed(Some(name), Some(NAME))),
            ] {
                let error = result.unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{name:?}");
                let message = error.to_string();
                assert!(message.starts_with(&format!("SPEECH_HOST_INVALID: {source} must")));
                assert!(name == ".ts.net" || !message.contains(name), "{name:?}");
            }
        }
        assert!(allowed(Some(""), None).is_err());
        let bytes = OsString::from_vec(b"box\xff.ts.net".to_vec());
        assert!(allowed_host(None, Some(bytes)).is_err());
    }

    /// Each case runs in its own process, so no test beside this one sees the variable.
    #[test]
    fn the_setting_is_read_from_the_environment() {
        const EXPECTED: &str = "SIDENOTE_SPEECH_HOST_TEST";
        if let Some(expected) = std::env::var_os(EXPECTED) {
            let actual = match speech_host() {
                Ok(name) => name.unwrap_or_default(),
                Err(_) => "refused".into(),
            };
            assert_eq!(OsString::from(actual), expected);
            return;
        }
        for (setting, expected) in [
            (None, ""),
            (Some(""), ""),
            (Some(NAME), NAME),
            (Some("box.example.com"), "refused"),
        ] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "service::speech::listener::tests::the_setting_is_read_from_the_environment",
                ])
                .env(EXPECTED, expected)
                .env_remove(HOST_SETTING);
            if let Some(setting) = setting {
                child.env(HOST_SETTING, setting);
            }
            let output = child.output().unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{setting:?}: {text}");
            assert!(text.contains("1 passed"), "{setting:?}: {text}");
        }
    }
}

#[cfg(test)]
mod upload_tests;
