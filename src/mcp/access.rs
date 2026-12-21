//! Private per-client bearer tokens, stored only as digests by the server.
use serde::{Deserialize, Serialize};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Write},
    path::Path,
};

const DEFAULT_TTL_SECS: i64 = 3600;
const MAX_TTL_SECS: i64 = 24 * 3600;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn is_live(expires_at_ms: Option<i64>) -> bool {
    expires_at_ms.is_some_and(|exp| now_ms() < exp)
}

fn parse_ttl(text: &str) -> io::Result<i64> {
    let secs = text.parse::<i64>().map_err(|_| denied())?;
    if !(1..=MAX_TTL_SECS).contains(&secs) {
        return Err(denied());
    }
    Ok(secs)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    client: String,
    revision: String,
    #[serde(default)]
    speech: bool,
    /// Scope bound at issuance. Missing on legacy grants, which the remote transport denies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<meetings_tools::ToolScope>,
    /// Explicit capability set bound at issuance. Missing on legacy grants, which remote denies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capabilities: Option<BTreeSet<meetings_tools::Capability>>,
    /// Expiration timestamp in Unix milliseconds. Missing or elapsed entries are denied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at_ms: Option<i64>,
}
impl Grant {
    pub(crate) fn revision(&self) -> &str {
        &self.revision
    }
    pub(crate) fn scope(&self) -> Option<&meetings_tools::ToolScope> {
        self.scope.as_ref()
    }
    pub(crate) fn capabilities(&self) -> Option<&BTreeSet<meetings_tools::Capability>> {
        self.capabilities.as_ref()
    }
    #[cfg(test)]
    pub(crate) fn expires_at_ms(&self) -> Option<i64> {
        self.expires_at_ms
    }
    pub(crate) fn access(&self) -> Option<meetings_tools::Access> {
        if self.speech || !is_live(self.expires_at_ms) {
            return None;
        }
        let scope = self.scope()?.clone();
        let capabilities = self.capabilities()?.clone();
        Some(meetings_tools::Access {
            workspace: meetings_domain::PERSONAL_WORKSPACE_ID,
            scope,
            grant_revision: Some(self.revision().to_owned()),
            capabilities: Some(capabilities),
        })
    }
}
/// Stored digests. Legacy entries are bare digests and carry no scope or capabilities.
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum StoredGrant {
    Legacy(String),
    Scoped {
        revision: String,
        scope: meetings_tools::ToolScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capabilities: Option<BTreeSet<meetings_tools::Capability>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at_ms: Option<i64>,
    },
}
impl StoredGrant {
    fn revision(&self) -> &str {
        match self {
            Self::Legacy(revision) => revision,
            Self::Scoped { revision, .. } => revision,
        }
    }
    fn scope(&self) -> Option<meetings_tools::ToolScope> {
        match self {
            Self::Legacy(_) => None,
            Self::Scoped { scope, .. } => Some(scope.clone()),
        }
    }
    fn capabilities(&self) -> Option<BTreeSet<meetings_tools::Capability>> {
        match self {
            Self::Legacy(_) => None,
            Self::Scoped { capabilities, .. } => capabilities.clone(),
        }
    }
    fn expires_at_ms(&self) -> Option<i64> {
        match self {
            Self::Legacy(_) => None,
            Self::Scoped { expires_at_ms, .. } => *expires_at_ms,
        }
    }
}
type Grants = BTreeMap<String, StoredGrant>;
fn denied() -> io::Error {
    io::Error::other("MCP_ACCESS_DENIED")
}

fn valid(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 64
        && label
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}
const MAX_STORE_BYTES: usize = 64 * 1024;

fn read(root: &Path) -> io::Result<Grants> {
    let directory = root.join("local/mcp");
    sidenote_sync::validate_private_directory(&directory).map_err(|_| denied())?;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join("clients.json"))?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o777 != 0o600
        || meta.nlink() != 1
    {
        return Err(denied());
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_STORE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_STORE_BYTES {
        return Err(denied());
    }
    serde_json::from_slice(&bytes).map_err(|_| denied())
}
pub(crate) fn current(root: &Path, client: &str) -> io::Result<Grant> {
    current_scope(root, client, false)
}
fn current_scope(root: &Path, client: &str, speech: bool) -> io::Result<Grant> {
    if !valid(client) {
        return Err(denied());
    }
    let key = if speech {
        format!("speech:{client}")
    } else {
        client.into()
    };
    let stored = read(root)?.remove(&key).ok_or_else(denied)?;
    Ok(Grant {
        client: client.into(),
        revision: stored.revision().to_owned(),
        speech,
        scope: stored.scope(),
        capabilities: stored.capabilities(),
        expires_at_ms: stored.expires_at_ms(),
    })
}
pub(crate) fn check(root: &Path, grant: &Grant) -> io::Result<()> {
    let live = current_scope(root, &grant.client, grant.speech)?;
    if live.revision != grant.revision
        || live.scope != grant.scope
        || live.capabilities != grant.capabilities
        || live.expires_at_ms != grant.expires_at_ms
    {
        return Err(denied());
    }
    if !grant.speech && grant.scope.is_some() && !is_live(live.expires_at_ms) {
        return Err(denied());
    }
    Ok(())
}
pub fn authenticate(root: &Path, bearer: &str) -> io::Result<Grant> {
    authenticate_scope(root, bearer, false)
}
pub(crate) fn authenticate_speech(root: &Path, bearer: &str) -> io::Result<Grant> {
    authenticate_scope(root, bearer, true)
}
fn authenticate_scope(root: &Path, bearer: &str, speech: bool) -> io::Result<Grant> {
    let (client, token) = bearer.split_once('.').ok_or_else(denied)?;
    if token.len() != 64 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(denied());
    }
    let grant = if speech {
        current_scope(root, client, true)
    } else {
        current(root, client)
    }?;
    let hash = blake3::hash(bearer.as_bytes()).to_hex().to_string();
    let difference = hash
        .bytes()
        .zip(grant.revision.bytes())
        .fold(0u8, |difference, (a, b)| difference | (a ^ b));
    if grant.revision.len() != hash.len() || difference != 0 {
        return Err(denied());
    }
    if !speech && grant.scope.is_some() && !is_live(grant.expires_at_ms) {
        return Err(denied());
    }
    Ok(grant)
}
fn update(
    root: &Path,
    action: &str,
    client: &str,
    output: Option<&Path>,
    scope: Option<meetings_tools::ToolScope>,
) -> io::Result<()> {
    update_with_policy(root, action, client, output, scope, None, None)
}
fn update_with_policy(
    root: &Path,
    action: &str,
    client: &str,
    output: Option<&Path>,
    scope: Option<meetings_tools::ToolScope>,
    capabilities: Option<BTreeSet<meetings_tools::Capability>>,
    ttl_secs: Option<i64>,
) -> io::Result<()> {
    if !valid(client)
        || !matches!(
            action,
            "grant" | "revoke" | "grant-speech" | "revoke-speech"
        )
        || ((scope.is_some() || capabilities.is_some() || ttl_secs.is_some()) && action != "grant")
    {
        return Err(denied());
    }
    if let Some(secs) = ttl_secs
        && !(1..=MAX_TTL_SECS).contains(&secs)
    {
        return Err(denied());
    }
    let _lock = crate::core::store_io::lock(&root.join("local/mcp/access.lock"))?;
    sidenote_sync::validate_private_directory(&root.join("local/mcp")).map_err(|_| denied())?;
    let mut grants = match read(root) {
        Ok(grants) => grants,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Grants::new(),
        Err(error) => return Err(error),
    };
    let client = if action.ends_with("-speech") {
        format!("speech:{client}")
    } else {
        client.into()
    };
    let granting = action.starts_with("grant");
    if granting {
        if grants.len() >= 128 && !grants.contains_key(&client) {
            return Err(denied());
        }
        let output = output.filter(|p| p.is_absolute()).ok_or_else(denied)?;
        sidenote_sync::validate_private_directory(output.parent().ok_or_else(denied)?)
            .map_err(|_| denied())?;
        let random = zeroize::Zeroizing::new(sidenote_sync::identity::random32());
        let encoded = zeroize::Zeroizing::new(hex::encode(random.as_slice()));
        let label = client.strip_prefix("speech:").unwrap_or(&client);
        let token = zeroize::Zeroizing::new(format!("{label}.{}", encoded.as_str()));
        let revision = blake3::hash(token.as_bytes()).to_hex().to_string();
        let stored = match scope {
            Some(scope) => {
                let caps = capabilities.unwrap_or_else(meetings_tools::Capability::default_session);
                let ttl = ttl_secs.unwrap_or(DEFAULT_TTL_SECS);
                let expires_at_ms = now_ms()
                    .checked_add(ttl.checked_mul(1000).ok_or_else(denied)?)
                    .ok_or_else(denied)?;
                StoredGrant::Scoped {
                    revision,
                    scope,
                    capabilities: Some(caps),
                    expires_at_ms: Some(expires_at_ms),
                }
            }
            None => StoredGrant::Legacy(revision),
        };
        grants.insert(client, stored);
        if serde_json::to_vec_pretty(&grants)?.len() > MAX_STORE_BYTES {
            return Err(denied());
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(output)?;
        if file
            .write_all(token.as_bytes())
            .and_then(|_| file.sync_all())
            .is_err()
        {
            let _ = fs::remove_file(output);
            return Err(denied());
        }
    } else {
        grants.remove(&client);
    }
    let result = crate::core::store_io::write(&root.join("local/mcp/clients.json"), &grants);
    if result.is_err()
        && granting
        && let Some(output) = output
    {
        let _ = fs::remove_file(output);
    }
    result
}
pub fn cli(args: &[std::ffi::OsString]) -> i32 {
    let fields = args
        .iter()
        .skip_while(|a| *a != "--mcp-access")
        .skip(1)
        .map(|a| a.to_str())
        .collect::<Vec<_>>();
    let result = match fields.as_slice() {
        [Some("grant"), Some(client), Some(output)] => update(
            &crate::core::state_dir(),
            "grant",
            client,
            Some(Path::new(output)),
            None,
        ),
        [
            Some("grant"),
            Some(client),
            Some(output),
            Some(scope),
            rest @ ..,
        ] if *scope != "speech" => {
            parse_grant_options(rest).and_then(|(capabilities, ttl_secs)| {
                let scope = meetings_tools::ToolScope::parse(scope).map_err(|_| denied())?;
                update_with_policy(
                    &crate::core::state_dir(),
                    "grant",
                    client,
                    Some(Path::new(output)),
                    Some(scope),
                    capabilities,
                    ttl_secs,
                )
            })
        }
        [Some("revoke"), Some(client)] => {
            update(&crate::core::state_dir(), "revoke", client, None, None)
        }
        [Some("grant"), Some(client), Some(output), Some("speech")] => update(
            &crate::core::state_dir(),
            "grant-speech",
            client,
            Some(Path::new(output)),
            None,
        ),
        [Some("revoke"), Some(client), Some("speech")] => update(
            &crate::core::state_dir(),
            "revoke-speech",
            client,
            None,
            None,
        ),
        _ => Err(denied()),
    };
    if result.is_ok() {
        println!("MCP_ACCESS_UPDATED");
        0
    } else {
        eprintln!("MCP_ACCESS_DENIED");
        2
    }
}

fn parse_grant_options(
    rest: &[Option<&str>],
) -> io::Result<(Option<BTreeSet<meetings_tools::Capability>>, Option<i64>)> {
    let mut capabilities = None;
    let mut ttl_secs = None;
    let mut index = 0;
    while index < rest.len() {
        match (rest.get(index), rest.get(index + 1)) {
            (Some(Some("--caps")), Some(Some(raw))) if capabilities.is_none() => {
                capabilities =
                    Some(meetings_tools::Capability::parse_list(raw).map_err(|_| denied())?);
                index += 2;
            }
            (Some(Some("--ttl")), Some(Some(raw))) if ttl_secs.is_none() => {
                ttl_secs = Some(parse_ttl(raw)?);
                index += 2;
            }
            _ => return Err(denied()),
        }
    }
    Ok((capabilities, ttl_secs))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deny_revoke_regrant_and_unsafe_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("token");
        assert!(current(root.path(), "phone").is_err());
        for client in ["../other", "Phone", "", "a/b"] {
            assert!(update(root.path(), "grant", client, Some(&output), None).is_err());
        }
        update(root.path(), "grant", "phone", Some(&output), None).unwrap();
        let token = zeroize::Zeroizing::new(fs::read_to_string(&output).unwrap());
        assert!(authenticate(root.path(), &token).is_ok());
        assert!(authenticate(root.path(), &format!("phone.{}", "0".repeat(64))).is_err());
        assert!(
            !fs::read_to_string(root.path().join("local/mcp/clients.json"))
                .unwrap()
                .contains(token.as_str())
        );
        assert!(update(root.path(), "grant", "phone", Some(&output), None).is_err());
        let old = current(root.path(), "phone").unwrap();
        check(root.path(), &old).unwrap();
        update(root.path(), "revoke", "phone", None, None).unwrap();
        assert!(check(root.path(), &old).is_err());
        fs::remove_file(&output).unwrap();
        update(root.path(), "grant", "phone", Some(&output), None).unwrap();
        assert!(check(root.path(), &old).is_err());
        let path = root.path().join("local/mcp/clients.json");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(current(root.path(), "phone").is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&path, "{synthetic-canary").unwrap();
        assert!(current(root.path(), "phone").is_err());
    }
    #[test]
    fn oversized_grant_preserves_readable_store() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        update(root, "grant", "phone", Some(&root.join("first")), None).unwrap();
        let path = root.join("local/mcp/clients.json");
        let before = fs::read(&path).unwrap();
        let output = root.join("second");
        let scope = meetings_tools::ToolScope::Project("x".repeat(MAX_STORE_BYTES));
        assert!(update(root, "grant", "other", Some(&output), Some(scope)).is_err());
        assert!(!output.exists());
        assert_eq!(fs::read(path).unwrap(), before);
        assert!(current(root, "phone").is_ok());
    }

    #[test]
    fn scoped_grants_bind_the_scope_at_issuance_and_legacy_grants_stay_scopeless() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("token");
        update(
            root.path(),
            "grant",
            "phone",
            Some(&output),
            Some(meetings_tools::ToolScope::Project("project-a".into())),
        )
        .unwrap();
        let grant = current(root.path(), "phone").unwrap();
        assert_eq!(
            grant.scope(),
            Some(&meetings_tools::ToolScope::Project("project-a".into()))
        );
        let access = grant.access().unwrap();
        assert_eq!(access.grant_revision.as_deref(), Some(grant.revision()));
        let token = zeroize::Zeroizing::new(fs::read_to_string(&output).unwrap());
        assert!(authenticate(root.path(), &token).unwrap().scope().is_some());
        fs::remove_file(&output).unwrap();
        update(root.path(), "revoke", "phone", None, None).unwrap();
        let mut dispatched = false;
        let result =
            super::super::direct_read(root.path(), &serde_json::to_value(&grant).unwrap(), |_| {
                dispatched = true;
                Ok(())
            });
        assert!(result.is_err());
        assert!(!dispatched);
        update(root.path(), "grant", "phone", Some(&output), None).unwrap();
        assert!(current(root.path(), "phone").unwrap().scope().is_none());
        assert!(current(root.path(), "phone").unwrap().access().is_none());
        assert!(
            update(
                root.path(),
                "grant-speech",
                "phone",
                Some(&output),
                Some(meetings_tools::ToolScope::AllMeetings),
            )
            .is_err()
        );
    }
    #[test]
    fn session_grants_default_to_proposals_only_and_enforce_expiry_and_caps() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("token");
        update(
            root.path(),
            "grant",
            "agent",
            Some(&output),
            Some(meetings_tools::ToolScope::AllMeetings),
        )
        .unwrap();
        let grant = current(root.path(), "agent").unwrap();
        assert_eq!(
            grant.capabilities(),
            Some(&meetings_tools::Capability::default_session())
        );
        let access = grant.access().unwrap();
        assert!(access.allows_tool("propose_task"));
        assert!(!access.allows_tool("get_meeting"));
        assert!(!access.allows_tool("transcript_slice"));
        assert!(!access.allows_tool("propose_memory"));
        assert!(!access.allows_tool("unknown_tool"));
        assert!(grant.expires_at_ms().is_some());

        let expired_revision = blake3::hash(b"expired-fixture").to_hex().to_string();
        let path = root.path().join("local/mcp/clients.json");
        crate::core::store_io::write(
            &path,
            &serde_json::json!({
                "expired": {
                    "revision": expired_revision,
                    "scope": meetings_tools::ToolScope::AllMeetings,
                    "capabilities": ["meetings:read"],
                    "expires_at_ms": now_ms() - 1000
                }
            }),
        )
        .unwrap();
        let expired = current(root.path(), "expired").unwrap();
        assert!(check(root.path(), &expired).is_err());
        assert!(expired.access().is_none());

        assert!(parse_grant_options(&[Some("--caps"), Some("meetings:admin")]).is_err());
        assert!(parse_grant_options(&[Some("--ttl"), Some("0")]).is_err());
        assert!(parse_grant_options(&[Some("--ttl"), Some("999999")]).is_err());
        assert!(
            parse_grant_options(&[
                Some("--caps"),
                Some("meetings:read,transcripts:read"),
                Some("--ttl"),
                Some("300"),
            ])
            .is_ok()
        );
    }
    #[test]
    fn legacy_string_digests_decode_without_a_scope() {
        let mut grants = Grants::new();
        grants.insert("phone".into(), StoredGrant::Legacy("digest".into()));
        let bytes = serde_json::to_vec(&grants).unwrap();
        assert_eq!(bytes, br#"{"phone":"digest"}"#.to_vec());
        let decoded: Grants = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded["phone"].revision(), "digest");
        assert!(decoded["phone"].scope().is_none());
    }
}
