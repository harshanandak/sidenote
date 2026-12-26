use super::{LocalRuntime, is_local, parse_base_url};
use std::{
    io::Read,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};
use ureq::{
    Agent, Error,
    config::Config,
    http::Uri,
    unversioned::{
        resolver::{ResolvedSocketAddrs, Resolver},
        transport::{Connector, DefaultConnector, NextTimeout},
    },
};

const MAX_BYTES: usize = 64 * 1024;
const MAX_MODELS: usize = 64;
const MAX_ID_CHARS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint(url::Url);

impl Endpoint {
    pub fn local(base: &str) -> Option<Self> {
        let mut url = parse_base_url(base).ok()?;
        if !matches!(url.scheme(), "http" | "https") || !is_local(&url) {
            return None;
        }
        url.set_path(&format!("{}/models", url.path().trim_end_matches('/')));
        Some(Self(url))
    }
}

#[derive(Debug)]
struct Loopback;

impl Resolver for Loopback {
    fn resolve(&self, uri: &Uri, _: &Config, _: NextTimeout) -> Result<ResolvedSocketAddrs, Error> {
        let host = uri.host().ok_or(Error::HostNotFound)?;
        let default_port = if uri.scheme_str() == Some("https") {
            443
        } else {
            80
        };
        let port = uri.port_u16().unwrap_or(default_port);
        let mut addresses = self.empty();
        // Keep the HTTP/TLS host intact while bypassing DNS and host-file aliases.
        if host.eq_ignore_ascii_case("localhost") {
            addresses.push(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port));
            addresses.push(SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port));
        } else {
            let ip = host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .ok()
                .filter(IpAddr::is_loopback)
                .ok_or(Error::HostNotFound)?;
            addresses.push(SocketAddr::new(ip, port));
        }
        Ok(addresses)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Unreachable,
    Incompatible,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredRuntime {
    pub runtime: LocalRuntime,
    pub base_url: &'static str,
    pub models: Vec<String>,
}

pub fn discover_local_runtimes() -> Vec<DiscoveredRuntime> {
    discover_with(&LocalRuntime::ALL, DefaultConnector::default)
}

fn discover_with<C: Connector>(
    runtimes: &[LocalRuntime],
    mut connector: impl FnMut() -> C,
) -> Vec<DiscoveredRuntime> {
    let mut found = Vec::new();
    for &runtime in runtimes {
        let base_url = runtime.base_url();
        let Some(endpoint) = Endpoint::local(base_url) else {
            continue;
        };
        if let Ok(models) = probe_with(&endpoint, None, connector()) {
            found.push(DiscoveredRuntime {
                runtime,
                base_url,
                models,
            });
        }
    }
    found
}

pub fn probe(endpoint: &Endpoint, current: Option<&str>) -> Result<Vec<String>, Failure> {
    probe_with(endpoint, current, DefaultConnector::default())
}

fn probe_with(
    endpoint: &Endpoint,
    current: Option<&str>,
    connector: impl Connector,
) -> Result<Vec<String>, Failure> {
    let config = Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(2)))
        .build();
    let response = Agent::with_parts(config, connector, Loopback)
        .get(endpoint.0.as_str())
        .call()
        .map_err(|_| Failure::Unreachable)?;
    if !response.status().is_success() {
        return Err(Failure::Incompatible);
    }
    read_catalog(response.into_body().into_reader(), current)
}

fn read_catalog(reader: impl Read, current: Option<&str>) -> Result<Vec<String>, Failure> {
    let mut bytes = Vec::new();
    let mut bounded = reader.take((MAX_BYTES + 1) as u64);
    bounded
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::Unreachable)?;
    if bytes.len() > MAX_BYTES {
        return Err(Failure::Incompatible);
    }
    let value =
        serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|_| Failure::Incompatible)?;
    let rows = value["data"].as_array().ok_or(Failure::Incompatible)?;
    let mut ids: Vec<_> = rows
        .iter()
        .filter_map(|row| {
            let raw = row["id"].as_str()?;
            let id = raw.trim();
            if id.is_empty()
                || id.starts_with('<')
                || id.chars().count() > MAX_ID_CHARS
                || raw.chars().any(|c| {
                    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
            {
                return None;
            }
            Some(id.to_owned())
        })
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if let Some(current) = current
        && let Ok(index) = ids.binary_search_by(|id| id.as_str().cmp(current))
        && index >= MAX_MODELS
    {
        ids.swap(MAX_MODELS - 1, index);
    }
    ids.truncate(MAX_MODELS);
    if !rows.is_empty() && ids.is_empty() {
        return Err(Failure::Incompatible);
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    use ureq::unversioned::transport::{Buffers, ConnectionDetails, LazyBuffers, Transport};

    #[derive(Debug)]
    struct Fixture(Option<&'static [u8]>);

    impl Connector for Fixture {
        type Out = FixtureTransport;

        fn connect(
            &self,
            details: &ConnectionDetails,
            _: Option<()>,
        ) -> Result<Option<Self::Out>, Error> {
            assert_eq!(details.uri.path(), "/v1/models");
            assert!(details.addrs.iter().all(|addr| addr.ip().is_loopback()));
            assert!(!details.addrs.is_empty());
            assert!(details.config.proxy().is_none());
            assert_eq!(
                details.config.timeouts().global,
                Some(std::time::Duration::from_secs(2))
            );
            let response = self.0.ok_or(Error::Timeout(details.timeout.reason))?;
            Ok(Some(FixtureTransport {
                buffers: LazyBuffers::new(2048, 2048),
                response,
            }))
        }
    }

    #[derive(Debug)]
    struct FixtureTransport {
        buffers: LazyBuffers,
        response: &'static [u8],
    }

    impl Transport for FixtureTransport {
        fn buffers(&mut self) -> &mut dyn Buffers {
            &mut self.buffers
        }

        fn transmit_output(&mut self, amount: usize, _: NextTimeout) -> Result<(), Error> {
            assert!(self.buffers.output()[..amount].starts_with(b"GET /v1/models HTTP/1.1"));
            Ok(())
        }

        fn await_input(&mut self, _: NextTimeout) -> Result<bool, Error> {
            let buf = self.buffers.input_append_buf();
            let size = buf.len().min(self.response.len());
            buf[..size].copy_from_slice(&self.response[..size]);
            self.response = &self.response[size..];
            self.buffers.input_appended(size);
            Ok(size > 0)
        }

        fn is_open(&mut self) -> bool {
            false
        }
    }

    #[test]
    fn local_models_accepts_only_bounded_loopback_metadata() {
        let endpoint = Endpoint::local("http://localhost:11343/v1").unwrap();
        let redirect = b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /unexpected\r\nContent-Length: 0\r\n\r\n";
        let valid = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"data\":[]}";
        assert_eq!(
            probe_with(&endpoint, None, Fixture(Some(valid))),
            Ok(vec![])
        );
        assert_eq!(
            probe_with(&endpoint, None, Fixture(Some(redirect))),
            Err(Failure::Incompatible)
        );
        assert_eq!(
            probe_with(&endpoint, None, Fixture(None)),
            Err(Failure::Unreachable)
        );
    }

    #[test]
    fn endpoints_allow_only_http_loopback_without_credentials() {
        for base in ["http://localhost:8080/v1/", "https://[::1]/v1"] {
            assert_eq!(Endpoint::local(base).unwrap().0.path(), "/v1/models");
        }
        assert!(Endpoint::local("https://localhost.example/v1").is_none());
        assert!(Endpoint::local("http://user:fixture@localhost/v1").is_none());
        assert!(Endpoint::local("http://localhost/v1?key=fixture").is_none());
    }

    #[test]
    fn catalog_model_ids_are_limited_by_characters() {
        let id_201 = "a".repeat(201);
        let id_256 = "b".repeat(256);
        let unicode_id_256 = "\u{e9}".repeat(256);
        let body = serde_json::json!({"data":[
            {"id":id_201}, {"id":id_256}, {"id":unicode_id_256}, {"id":"c".repeat(257)},
        ]})
        .to_string();
        assert_eq!(
            read_catalog(body.as_bytes(), None),
            Ok(vec![id_201, id_256, unicode_id_256])
        );
    }

    #[test]
    fn valid_catalog_bodies_stop_at_the_first_byte_over_the_limit() {
        let mut body = br#"{"data":[]}"#.to_vec();
        body.resize(65_536, b' ');
        assert_eq!(read_catalog(body.as_slice(), None), Ok(vec![]));
        body.push(b' ');
        assert_eq!(
            read_catalog(body.as_slice(), None),
            Err(Failure::Incompatible)
        );

        body.push(b' ');
        let mut reader = std::io::Cursor::new(body);
        assert_eq!(read_catalog(&mut reader, None), Err(Failure::Incompatible));
        assert_eq!(reader.position(), 65_537);
    }

    #[test]
    fn catalogs_distinguish_empty_invalid_and_bounded_model_lists() {
        let read = |body: &str| read_catalog(body.as_bytes(), None);
        assert_eq!(read(r#"{"data":[]}"#), Ok(vec![]));
        assert_eq!(read(r#"{"error":"fixture"}"#), Err(Failure::Incompatible));
        let fixture = r#"{"data":[{"id":"large"},{"id":"large"},{"id":"invalid\nline"}]}"#;
        assert_eq!(read(fixture), Ok(vec!["large".into()]));
        let unsafe_ids =
            serde_json::json!({"data":[{"id":"a".repeat(257)},{"id":"synthetic\u{202e}"}]});
        assert_eq!(read(&unsafe_ids.to_string()), Err(Failure::Incompatible));
        let rows: Vec<_> = (0..100)
            .map(|n| serde_json::json!({"id":format!("model-{n:03}")}))
            .collect();
        assert_eq!(
            read(&serde_json::json!({"data":rows}).to_string())
                .unwrap()
                .len(),
            MAX_MODELS
        );
    }

    #[test]
    fn capped_catalog_keeps_only_a_returned_valid_current_model() {
        let mut rows: Vec<_> = (0..65)
            .rev()
            .map(|n| serde_json::json!({"id":format!("model-{n:03}")}))
            .collect();
        rows.push(serde_json::json!({"id":"model-064"}));
        rows.push(serde_json::json!({"id":"<invalid>"}));
        let body = serde_json::json!({"data":rows}).to_string();
        let read = |id| read_catalog(body.as_bytes(), Some(id)).unwrap();
        let mut expected: Vec<_> = (0..64).map(|n| format!("model-{n:03}")).collect();
        for id in ["model-000", "model-063", "missing", "<invalid>"] {
            assert_eq!(read(id), expected);
        }
        expected[63] = "model-064".into();
        assert_eq!(read("model-064"), expected);
    }

    #[derive(Debug)]
    struct PortFixture(&'static [(u16, Option<&'static [u8]>)]);

    impl Connector for PortFixture {
        type Out = FixtureTransport;

        fn connect(
            &self,
            details: &ConnectionDetails,
            _: Option<()>,
        ) -> Result<Option<Self::Out>, Error> {
            assert_eq!(details.uri.path(), "/v1/models");
            assert!(details.addrs.iter().all(|addr| addr.ip().is_loopback()));
            assert!(!details.addrs.is_empty());
            assert!(details.config.proxy().is_none());
            assert_eq!(
                details.config.timeouts().global,
                Some(std::time::Duration::from_secs(2))
            );
            let port = details.uri.port_u16().unwrap_or(80);
            let response = self
                .0
                .iter()
                .find_map(|(p, r)| (*p == port).then_some(*r))
                .flatten()
                .ok_or(Error::Timeout(details.timeout.reason))?;
            Ok(Some(FixtureTransport {
                buffers: LazyBuffers::new(2048, 2048),
                response,
            }))
        }
    }

    #[test]
    fn discover_local_runtimes_returns_all_available_loopback_servers() {
        const ALL_UP: &[(u16, Option<&[u8]>)] = &[
            (
                11434,
                Some(b"HTTP/1.1 200 OK\r\nContent-Length: 28\r\n\r\n{\"data\":[{\"id\":\"llama3.2\"}]}"),
            ),
            (
                1234,
                Some(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 30\r\n\r\n{\"data\":[{\"id\":\"qwen2.5-7b\"}]}",
                ),
            ),
            (
                8080,
                Some(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 30\r\n\r\n{\"data\":[{\"id\":\"gemma-3-4b\"}]}",
                ),
            ),
        ];
        assert_eq!(
            discover_with(&LocalRuntime::ALL, || PortFixture(ALL_UP)),
            vec![
                DiscoveredRuntime {
                    runtime: LocalRuntime::Ollama,
                    base_url: LocalRuntime::Ollama.base_url(),
                    models: vec!["llama3.2".into()],
                },
                DiscoveredRuntime {
                    runtime: LocalRuntime::LmStudio,
                    base_url: LocalRuntime::LmStudio.base_url(),
                    models: vec!["qwen2.5-7b".into()],
                },
                DiscoveredRuntime {
                    runtime: LocalRuntime::LlamaCpp,
                    base_url: LocalRuntime::LlamaCpp.base_url(),
                    models: vec!["gemma-3-4b".into()],
                },
            ]
        );
    }

    #[test]
    fn discover_local_runtimes_skips_unreachable_and_incompatible_but_keeps_empty() {
        const PARTIAL: &[(u16, Option<&[u8]>)] = &[
            (
                11434,
                Some(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"data\":[]}"),
            ),
            (1234, None),
            (
                8080,
                Some(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /other\r\nContent-Length: 0\r\n\r\n"),
            ),
        ];
        assert_eq!(
            discover_with(&LocalRuntime::ALL, || PortFixture(PARTIAL)),
            vec![DiscoveredRuntime {
                runtime: LocalRuntime::Ollama,
                base_url: LocalRuntime::Ollama.base_url(),
                models: vec![],
            }]
        );

        const BAD_JSON: &[(u16, Option<&[u8]>)] = &[
            (
                11434,
                Some(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n"),
            ),
            (
                1234,
                Some(b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\n{\"error\":\"nope\"}"),
            ),
            (
                8080,
                Some(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 30\r\n\r\n{\"data\":[{\"id\":\"gemma-3-4b\"}]}",
                ),
            ),
        ];
        assert_eq!(
            discover_with(&LocalRuntime::ALL, || PortFixture(BAD_JSON)),
            vec![DiscoveredRuntime {
                runtime: LocalRuntime::LlamaCpp,
                base_url: LocalRuntime::LlamaCpp.base_url(),
                models: vec!["gemma-3-4b".into()],
            }]
        );
        assert_eq!(discover_with(&[], || PortFixture(&[])), vec![]);
    }
}
