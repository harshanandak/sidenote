//! Opt-in per-workspace enrollment, device pairing, and revocable Ed25519 rosters.
use super::{
    DeviceSettings, device,
    store_io::{self, invalid},
};
use meetings_domain::{Id, PERSONAL_WORKSPACE_ID, entity::Workspace};
use serde::{Deserialize, Serialize};
use sidenote_sync::identity::{Identity, random32, verify};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

/// Local-only directory holding trust state and the platform-protected device signing key.
pub const TRUST_DIR: &str = "local/sync-trust";
/// Content-addressed directory retaining exact bytes of revoked device journals.
pub(super) const RETAINED_DIR: &str = "state/retained-v1";
const PENDING_IDENTITY: &str = "local/sync-trust-pending/device-identity.bin";
const TRUST_PATH: &str = "local/sync-trust/trust.json";
const IDENTITY_PATH: &str = "local/sync-trust/device-identity.bin";
const ACTIVATION_PATH: &str = "local/sync-trust.activated";
const STAGING_DIR: &str = "local/sync-trust-staging";
const STAGED_TRUST_PATH: &str = "local/sync-trust-staging/trust.json";
const STAGED_IDENTITY_PATH: &str = "local/sync-trust-staging/device-identity.bin";
const TRUST_VERSION: u32 = 1;
const MAX_TRUST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_IDENTITY_BYTES: u64 = 64 * 1024;
const MAX_MARKER_BYTES: u64 = 4096;
const MAX_ROSTER_EVENTS: usize = 4096;
const MAX_ACTIVE_DEVICES: usize = 64;

/// Action recorded in an append-only, hash-chained workspace roster event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RosterAction {
    /// Creates the workspace roster and binds the founding device key.
    Genesis,
    /// Authorizes an additional device key signed by an active member.
    Add,
    /// Revokes an active device key, pins pre-revocation history, and advances epoch.
    Revoke,
}

/// Signed, hash-chained roster mutation bound to a single workspace UUID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RosterEvent {
    pub workspace_id: Id<Workspace>,
    pub seq: u64,
    pub epoch: u64,
    pub prev_hash: Option<String>,
    pub action: RosterAction,
    pub author_device_id: String,
    pub target_device_id: String,
    pub target_public_key: Option<String>,
    /// Pre-revocation v3 journal hashes (`rel_path -> blake3_hex`) signed by the revoker.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pinned_history: BTreeMap<String, String>,
    /// Informational timestamp only; never used to order revocation acceptance.
    pub at: u64,
    pub signature: String,
}

impl RosterEvent {
    fn signing_bytes(&self) -> io::Result<Vec<u8>> {
        domain_json(
            b"sidenote-roster-v3\0",
            &(
                self.workspace_id,
                self.seq,
                self.epoch,
                &self.prev_hash,
                &self.action,
                &self.author_device_id,
                &self.target_device_id,
                &self.target_public_key,
                &self.pinned_history,
                self.at,
            ),
        )
    }

    fn signed(mut self, identity: &Identity) -> io::Result<Self> {
        self.at = chrono::Utc::now()
            .timestamp_nanos_opt()
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| invalid("Invalid clock"))?;
        self.signature = hex::encode(identity.sign(&self.signing_bytes()?));
        Ok(self)
    }
}

/// Verified in-memory projection of a workspace roster chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedRoster {
    pub workspace_id: Id<Workspace>,
    pub genesis_hash: String,
    pub head_hash: String,
    pub seq: u64,
    pub epoch: u64,
    pub active: BTreeMap<String, [u8; 32]>,
    pub revoked: BTreeMap<String, [u8; 32]>,
    pub pinned_v2: BTreeMap<String, String>,
    pub revoked_pins: BTreeMap<String, String>,
}

/// Signed pairing invitation created by an active workspace device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingInvite {
    pub workspace_id: Id<Workspace>,
    pub sponsor_device_id: String,
    pub sponsor_public_key: String,
    pub nonce: String,
    pub roster: Vec<RosterEvent>,
    pub signature: String,
}

/// Signed proof-of-possession request created by a joining device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinRequest {
    pub workspace_id: Id<Workspace>,
    pub device_id: String,
    pub public_key: String,
    pub nonce: String,
    pub signature: String,
}

/// Signed roster update granting a joining device membership in the workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingGrant {
    pub workspace_id: Id<Workspace>,
    pub nonce: String,
    pub joined_device_id: String,
    pub joined_public_key: String,
    pub roster: Vec<RosterEvent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustFile {
    version: u32,
    workspace_id: Id<Workspace>,
    local_device_id: String,
    genesis_hash: String,
    roster_head_hash: String,
    roster_seq: u64,
    roster_epoch: u64,
    roster: Vec<RosterEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActivationMarker {
    version: u32,
    workspace_id: Id<Workspace>,
    local_device_id: String,
    genesis_hash: String,
}

impl TrustFile {
    fn from_roster(
        workspace_id: Id<Workspace>,
        local_device_id: String,
        roster: &VerifiedRoster,
        events: Vec<RosterEvent>,
    ) -> Self {
        Self {
            version: TRUST_VERSION,
            workspace_id,
            local_device_id,
            genesis_hash: roster.genesis_hash.clone(),
            roster_head_hash: roster.head_hash.clone(),
            roster_seq: roster.seq,
            roster_epoch: roster.epoch,
            roster: events,
        }
    }

    fn sync_head(&mut self, roster: &VerifiedRoster, events: Vec<RosterEvent>) {
        self.genesis_hash = roster.genesis_hash.clone();
        self.roster_head_hash = roster.head_hash.clone();
        self.roster_seq = roster.seq;
        self.roster_epoch = roster.epoch;
        self.roster = events;
    }

    fn encoded(&self) -> io::Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() as u64 > MAX_TRUST_BYTES {
            return Err(invalid("Workspace trust state exceeds 4 MiB limit"));
        }
        Ok(bytes)
    }

    fn save(&self, root: &Path) -> io::Result<()> {
        let bytes = self.encoded()?;
        store_io::publish_artifact(&root.join(TRUST_PATH), &bytes, true, false).map(drop)
    }
}

/// Verified trust handle loaded from `local/sync-trust/`.
pub struct LoadedTrust {
    file: TrustFile,
    pub roster: VerifiedRoster,
    identity: Identity,
}

impl LoadedTrust {
    /// Returns the enrolled workspace UUID.
    pub fn workspace_id(&self) -> Id<Workspace> {
        self.file.workspace_id
    }
    /// Returns the local device id bound to this trust state.
    pub fn local_device_id(&self) -> &str {
        &self.file.local_device_id
    }
    /// Returns a clone of the verified signed roster event chain.
    pub fn events(&self) -> Vec<RosterEvent> {
        self.file.roster.clone()
    }
    /// Returns true if this device is currently active in the workspace roster.
    pub fn is_local_active(&self) -> bool {
        self.roster.active.get(&self.file.local_device_id) == Some(&self.identity.public())
    }

    /// Signs a v3 journal payload; refuses when the local device is not active.
    pub fn sign_journal_v3(&self, signing_bytes: &[u8]) -> io::Result<String> {
        if !self.is_local_active() {
            return Err(invalid("Local device is not active in workspace roster"));
        }
        Ok(hex::encode(self.identity.sign(signing_bytes)))
    }

    /// Verifies a v3 journal against workspace binding, roster status, and signed revocation pins.
    pub fn verify_journal_v3(
        &self,
        workspace_id: Id<Workspace>,
        device_id: &str,
        rel_path: &str,
        raw_bytes: &[u8],
        signing_bytes: &[u8],
        signature_hex: &str,
    ) -> io::Result<()> {
        if workspace_id != self.file.workspace_id {
            return Err(invalid("Journal workspace mismatch"));
        }
        let sig = decode_hex::<64>(signature_hex, "journal signature")?;
        if let Some(key) = self.roster.active.get(device_id) {
            return verify(key, signing_bytes, &sig)
                .map_err(|_| invalid("Invalid v3 journal signature"));
        }
        let key = self
            .roster
            .revoked
            .get(device_id)
            .ok_or_else(|| invalid("Unknown device not in workspace roster"))?;
        if self.roster.revoked_pins.get(rel_path)
            != Some(&blake3::hash(raw_bytes).to_hex().to_string())
        {
            return Err(invalid("Revoked device journal not in pinned history"));
        }
        verify(key, signing_bytes, &sig)
            .map_err(|_| invalid("Invalid historical v3 journal signature"))
    }

    /// Verifies an unsigned v2 journal against the exact bytes signed in genesis.
    pub fn verify_pinned_v2(&self, rel_path: &str, raw_bytes: &[u8]) -> io::Result<()> {
        if self.roster.pinned_v2.get(rel_path)
            == Some(&blake3::hash(raw_bytes).to_hex().to_string())
        {
            Ok(())
        } else {
            Err(invalid("Unseen or modified unsigned v2 journal rejected"))
        }
    }
}

fn domain_json<T: Serialize>(tag: &[u8], value: &T) -> io::Result<Vec<u8>> {
    let mut out = tag.to_vec();
    serde_json::to_writer(&mut out, value)?;
    Ok(out)
}

fn decode_hex<const N: usize>(value: &str, label: &str) -> io::Result<[u8; N]> {
    let bytes = hex::decode(value).map_err(|_| invalid(&format!("Invalid hex for {label}")))?;
    bytes
        .as_slice()
        .try_into()
        .map_err(|_| invalid(&format!("Invalid length for {label}")))
}

fn valid_pin_entry(target: Option<&str>, path: &str, digest: &str) -> bool {
    let valid_path = match target {
        Some(dev) => path.starts_with(&format!("state/{dev}/")),
        None => path
            .strip_prefix("state/")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(dev, _)| device::valid_id(dev)),
    };
    valid_path
        && path.ends_with(".json")
        && !path.contains('\\')
        && !path.contains("..")
        && digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Acquires the exclusive local trust lock so trust mutations exclude publication and compaction.
pub(super) fn trust_lock(root: &Path) -> io::Result<store_io::LockGuard> {
    store_io::lock(&root.join("local/locks/sync-trust.lock"))
}

/// Acquires the shared local trust lock so trust reads do not block other stores.
pub(super) fn trust_read_lock(root: &Path) -> io::Result<store_io::LockGuard> {
    store_io::shared_lock(&root.join("local/locks/sync-trust.lock"))
}

/// Validates a complete workspace roster chain from genesis.
pub fn verify_roster(
    expected_workspace: Option<Id<Workspace>>,
    events: &[RosterEvent],
) -> io::Result<VerifiedRoster> {
    if events.is_empty() || events.len() > MAX_ROSTER_EVENTS {
        return Err(invalid("Invalid workspace roster size"));
    }
    if serde_json::to_vec(events)?.len() as u64 > MAX_TRUST_BYTES {
        return Err(invalid("Workspace trust state exceeds 4 MiB limit"));
    }
    let workspace_id = events[0].workspace_id;
    if workspace_id == PERSONAL_WORKSPACE_ID
        || expected_workspace.is_some_and(|e| e != workspace_id)
    {
        return Err(invalid("Invalid or mismatched roster workspace id"));
    }
    let (mut active, mut revoked, mut used_keys) =
        (BTreeMap::new(), BTreeMap::new(), BTreeSet::new());
    let (mut pinned_v2, mut revoked_pins) = (BTreeMap::new(), BTreeMap::new());
    let (mut prev_hash, mut genesis_hash, mut epoch) = (None, String::new(), 0u64);
    for (index, ev) in events.iter().enumerate() {
        let seq = u64::try_from(index).map_err(|_| invalid("Roster sequence overflow"))?;
        if ev.workspace_id != workspace_id
            || ev.seq != seq
            || !device::valid_id(&ev.author_device_id)
            || !device::valid_id(&ev.target_device_id)
            || ev.prev_hash != prev_hash
        {
            return Err(invalid("Invalid roster event link or metadata"));
        }
        let payload = ev.signing_bytes()?;
        let sig = decode_hex::<64>(&ev.signature, "roster signature")?;
        let current_hash = blake3::hash(&payload).to_hex().to_string();
        match ev.action {
            RosterAction::Genesis => {
                if index != 0
                    || ev.epoch != 0
                    || ev.author_device_id != ev.target_device_id
                    || ev
                        .pinned_history
                        .iter()
                        .any(|(p, h)| !valid_pin_entry(None, p, h))
                {
                    return Err(invalid("Invalid roster genesis event"));
                }
                let key = decode_hex::<32>(
                    ev.target_public_key
                        .as_deref()
                        .ok_or_else(|| invalid("Genesis missing key"))?,
                    "genesis public key",
                )?;
                verify(&key, &payload, &sig).map_err(|_| invalid("Invalid genesis signature"))?;
                active.insert(ev.target_device_id.clone(), key);
                used_keys.insert(key);
                pinned_v2.extend(ev.pinned_history.clone());
                genesis_hash = current_hash.clone();
            }
            RosterAction::Add => {
                if index == 0
                    || ev.epoch != epoch
                    || !ev.pinned_history.is_empty()
                    || active.contains_key(&ev.target_device_id)
                    || revoked.contains_key(&ev.target_device_id)
                    || active.len() >= MAX_ACTIVE_DEVICES
                {
                    return Err(invalid("Invalid roster add event"));
                }
                let author = active
                    .get(&ev.author_device_id)
                    .ok_or_else(|| invalid("Roster add author not active"))?;
                verify(author, &payload, &sig).map_err(|_| invalid("Invalid add signature"))?;
                let key = decode_hex::<32>(
                    ev.target_public_key
                        .as_deref()
                        .ok_or_else(|| invalid("Add missing key"))?,
                    "target public key",
                )?;
                if !used_keys.insert(key) {
                    return Err(invalid("Roster public key cannot be reused"));
                }
                active.insert(ev.target_device_id.clone(), key);
            }
            RosterAction::Revoke => {
                let next_epoch = epoch
                    .checked_add(1)
                    .ok_or_else(|| invalid("Roster epoch overflow"))?;
                if index == 0
                    || ev.epoch != next_epoch
                    || ev.target_public_key.is_some()
                    || ev
                        .pinned_history
                        .iter()
                        .any(|(p, h)| !valid_pin_entry(Some(&ev.target_device_id), p, h))
                {
                    return Err(invalid("Invalid roster revoke event"));
                }
                let author = active
                    .get(&ev.author_device_id)
                    .ok_or_else(|| invalid("Roster revoke author not active"))?;
                verify(author, &payload, &sig).map_err(|_| invalid("Invalid revoke signature"))?;
                if active.len() <= 1 {
                    return Err(invalid("Cannot revoke the last active device"));
                }
                let removed = active
                    .remove(&ev.target_device_id)
                    .ok_or_else(|| invalid("Target device not active"))?;
                revoked.insert(ev.target_device_id.clone(), removed);
                revoked_pins.extend(ev.pinned_history.clone());
                epoch = next_epoch;
            }
        }
        prev_hash = Some(current_hash);
    }
    Ok(VerifiedRoster {
        workspace_id,
        genesis_hash,
        head_hash: prev_hash.ok_or_else(|| invalid("Missing roster head hash"))?,
        seq: (events.len() - 1) as u64,
        epoch,
        active,
        revoked,
        pinned_v2,
        revoked_pins,
    })
}

/// Validates that `incoming` strictly extends `local` with no rollback or fork.
pub fn verify_roster_advance(
    local: &[RosterEvent],
    incoming: &[RosterEvent],
) -> io::Result<VerifiedRoster> {
    let current = verify_roster(None, local)?;
    let next = verify_roster(Some(current.workspace_id), incoming)?;
    if incoming.len() < local.len() || incoming[..local.len()] != *local {
        return Err(invalid("Roster rollback or fork rejected"));
    }
    Ok(next)
}

/// Returns true once the atomic enrollment activation marker exists under the state root.
pub fn is_enrolled(root: &Path) -> io::Result<bool> {
    root.join(ACTIVATION_PATH).try_exists()
}

/// Loads and verifies workspace trust when enrolled, returning `Ok(None)` in legacy mode.
pub fn load_if_enrolled(root: &Path) -> io::Result<Option<LoadedTrust>> {
    if !is_enrolled(root)? {
        return Ok(None);
    }
    load_required(root).map(Some)
}

fn verify_trust_payloads(
    root: &Path,
    trust_bytes: &[u8],
    id_bytes: &[u8],
) -> io::Result<LoadedTrust> {
    let file: TrustFile = serde_json::from_slice(trust_bytes)
        .map_err(|_| invalid("Workspace trust state is corrupt"))?;
    if file.version != TRUST_VERSION || !device::valid_id(&file.local_device_id) {
        return Err(invalid("Invalid workspace trust version or device id"));
    }
    let settings = DeviceSettings::read_in(root)?;
    if !settings.id.is_empty() && settings.id != file.local_device_id {
        return Err(invalid("Local device id does not match workspace trust"));
    }
    let roster = verify_roster(Some(file.workspace_id), &file.roster)?;
    if (
        &roster.genesis_hash,
        &roster.head_hash,
        roster.seq,
        roster.epoch,
    ) != (
        &file.genesis_hash,
        &file.roster_head_hash,
        file.roster_seq,
        file.roster_epoch,
    ) {
        return Err(invalid("Workspace trust metadata mismatch"));
    }
    let identity = Identity::from_protected(id_bytes)
        .map_err(|_| invalid("Local protected device identity is corrupt"))?;
    let expected = roster
        .active
        .get(&file.local_device_id)
        .or_else(|| roster.revoked.get(&file.local_device_id))
        .ok_or_else(|| invalid("Local device key absent from workspace roster"))?;
    if *expected != identity.public() {
        return Err(invalid("Local device identity does not match roster"));
    }
    Ok(LoadedTrust {
        file,
        roster,
        identity,
    })
}

fn clear_staging(root: &Path) {
    let _ = fs::remove_file(root.join(STAGED_TRUST_PATH));
    let _ = fs::remove_file(root.join(STAGED_IDENTITY_PATH));
    let _ = fs::remove_dir(root.join(STAGING_DIR));
}

fn activate_enrollment(root: &Path, file: &TrustFile, protected: &[u8]) -> io::Result<()> {
    if let Some(msg) = super::sync_state::pending_legacy_import_error(root, &file.local_device_id)?
    {
        return Err(invalid(&msg));
    }
    clear_staging(root);
    let trust_bytes = file.encoded()?;
    let staged_identity = root.join(STAGED_IDENTITY_PATH);
    let staged_trust = root.join(STAGED_TRUST_PATH);
    store_io::publish_artifact(&staged_identity, protected, true, false)?;
    #[cfg(test)]
    activation_fault::check(ActivationStep::StageIdentity)?;
    store_io::publish_artifact(&staged_trust, &trust_bytes, true, false)?;
    #[cfg(test)]
    activation_fault::check(ActivationStep::StageTrust)?;
    let staged_id_bytes = store_io::read_bounded(&staged_identity, MAX_IDENTITY_BYTES)?;
    let staged_trust_bytes = store_io::read_bounded(&staged_trust, MAX_TRUST_BYTES)?;
    let validated = verify_trust_payloads(root, &staged_trust_bytes, &staged_id_bytes)?;
    store_io::publish_artifact(&root.join(IDENTITY_PATH), &staged_id_bytes, true, false)?;
    #[cfg(test)]
    activation_fault::check(ActivationStep::PublishIdentity)?;
    store_io::publish_artifact(&root.join(TRUST_PATH), &staged_trust_bytes, true, false)?;
    #[cfg(test)]
    activation_fault::check(ActivationStep::PublishTrust)?;
    let live_id_bytes = store_io::read_bounded(&root.join(IDENTITY_PATH), MAX_IDENTITY_BYTES)?;
    let live_trust_bytes = store_io::read_bounded(&root.join(TRUST_PATH), MAX_TRUST_BYTES)?;
    let live = verify_trust_payloads(root, &live_trust_bytes, &live_id_bytes)?;
    if (
        live.file.workspace_id,
        live.file.local_device_id.as_str(),
        live.file.genesis_hash.as_str(),
    ) != (
        validated.file.workspace_id,
        validated.file.local_device_id.as_str(),
        validated.file.genesis_hash.as_str(),
    ) {
        return Err(invalid(
            "Activated workspace trust does not match staged state",
        ));
    }
    let marker = ActivationMarker {
        version: TRUST_VERSION,
        workspace_id: live.file.workspace_id,
        local_device_id: live.file.local_device_id,
        genesis_hash: live.file.genesis_hash,
    };
    let marker_bytes = serde_json::to_vec(&marker)?;
    store_io::publish(&root.join(ACTIVATION_PATH), &marker_bytes)?;
    #[cfg(test)]
    activation_fault::check(ActivationStep::PublishMarker)?;
    let _ = load_required(root)?;
    clear_staging(root);
    Ok(())
}

/// Loads and strictly verifies workspace trust, failing closed on missing or corrupt state.
pub fn load_required(root: &Path) -> io::Result<LoadedTrust> {
    let marker_bytes = store_io::read_bounded(&root.join(ACTIVATION_PATH), MAX_MARKER_BYTES)
        .map_err(|_| invalid("Workspace trust activation marker is missing or unreadable"))?;
    let marker: ActivationMarker = serde_json::from_slice(&marker_bytes)
        .map_err(|_| invalid("Workspace trust activation marker is corrupt"))?;
    if marker.version != TRUST_VERSION || !device::valid_id(&marker.local_device_id) {
        return Err(invalid("Invalid workspace trust activation marker"));
    }
    let trust_bytes = store_io::read_bounded(&root.join(TRUST_PATH), MAX_TRUST_BYTES)
        .map_err(|_| invalid("Workspace trust state is missing or unreadable"))?;
    let id_bytes = store_io::read_bounded(&root.join(IDENTITY_PATH), MAX_IDENTITY_BYTES)
        .map_err(|_| invalid("Local protected device identity is missing"))?;
    let loaded = verify_trust_payloads(root, &trust_bytes, &id_bytes)?;
    if (
        loaded.file.workspace_id,
        loaded.file.local_device_id.as_str(),
        loaded.file.genesis_hash.as_str(),
    ) != (
        marker.workspace_id,
        marker.local_device_id.as_str(),
        marker.genesis_hash.as_str(),
    ) {
        return Err(invalid("Workspace trust activation marker mismatch"));
    }
    Ok(loaded)
}

/// Scans existing v2 journals within per-store bounds and pins only valid v2 files by BLAKE3 hash.
pub fn scan_v2_pins(root: &Path) -> io::Result<BTreeMap<String, String>> {
    super::sync_state::collect_v2_pins(root)
}

/// Opts this installation into a new unique workspace UUID with a signed roster and protected key.
pub fn enroll(root: &Path) -> io::Result<Id<Workspace>> {
    let settings = DeviceSettings::load_in(root)?;
    let _lock = trust_lock(root)?;
    if is_enrolled(root)? {
        return Err(invalid("Workspace trust is already enrolled"));
    }
    if let Some(msg) = super::sync_state::pending_legacy_import_error(root, &settings.id)? {
        return Err(invalid(&msg));
    }
    let workspace_id = Id::<Workspace>::new_v7();
    let identity = Identity::generate();
    let protected = identity
        .protect_bytes()
        .map_err(|_| invalid("Could not protect local device identity"))?;
    let events = vec![
        RosterEvent {
            workspace_id,
            seq: 0,
            epoch: 0,
            prev_hash: None,
            action: RosterAction::Genesis,
            author_device_id: settings.id.clone(),
            target_device_id: settings.id.clone(),
            target_public_key: Some(hex::encode(identity.public())),
            pinned_history: scan_v2_pins(root)?,
            at: 0,
            signature: String::new(),
        }
        .signed(&identity)?,
    ];
    let roster = verify_roster(Some(workspace_id), &events)?;
    let file = TrustFile::from_roster(workspace_id, settings.id, &roster, events);
    activate_enrollment(root, &file, &protected)?;
    Ok(workspace_id)
}

fn verify_invite(invite: &PairingInvite) -> io::Result<VerifiedRoster> {
    let roster = verify_roster(Some(invite.workspace_id), &invite.roster)?;
    let sponsor = roster
        .active
        .get(&invite.sponsor_device_id)
        .ok_or_else(|| invalid("Pairing sponsor is not active"))?;
    if *sponsor != decode_hex::<32>(&invite.sponsor_public_key, "sponsor public key")? {
        return Err(invalid("Pairing invite sponsor key mismatch"));
    }
    let _ = decode_hex::<32>(&invite.nonce, "pairing nonce")?;
    let sig = decode_hex::<64>(&invite.signature, "pairing invite signature")?;
    let payload = domain_json(
        b"sidenote-pair-invite-v3\0",
        &(
            invite.workspace_id,
            &invite.sponsor_device_id,
            &invite.sponsor_public_key,
            &invite.nonce,
            &roster.head_hash,
        ),
    )?;
    verify(sponsor, &payload, &sig).map_err(|_| invalid("Invalid pairing invite signature"))?;
    Ok(roster)
}

/// Creates a signed pairing invitation from an active enrolled device.
pub fn create_pairing_invite(root: &Path) -> io::Result<PairingInvite> {
    let trust = load_required(root)?;
    if !trust.is_local_active() {
        return Err(invalid("Only an active device can create an invite"));
    }
    let sponsor_public_key = hex::encode(trust.identity.public());
    let nonce = hex::encode(random32());
    let payload = domain_json(
        b"sidenote-pair-invite-v3\0",
        &(
            trust.file.workspace_id,
            &trust.file.local_device_id,
            &sponsor_public_key,
            &nonce,
            &trust.roster.head_hash,
        ),
    )?;
    Ok(PairingInvite {
        workspace_id: trust.file.workspace_id,
        sponsor_device_id: trust.file.local_device_id,
        sponsor_public_key,
        nonce,
        roster: trust.file.roster,
        signature: hex::encode(trust.identity.sign(&payload)),
    })
}

fn read_bounded_uncached(path: &Path, cap: u64) -> io::Result<Vec<u8>> {
    use std::io::Read;
    store_io::reject_reparse(path)?;
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid("Local journal entry is not a regular file"));
    }
    let file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Local journal entry is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(invalid("Local journal exceeds size limit"));
    }
    Ok(bytes)
}

fn reject_incompatible_local_state(
    root: &Path,
    local_device_id: &str,
    roster: &VerifiedRoster,
) -> io::Result<()> {
    let incompatible = || {
        invalid(
            "Existing local journal history cannot be adopted when joining a workspace; pair using a separate clean data directory",
        )
    };
    if let Some(msg) = super::sync_state::pending_legacy_import_error(root, local_device_id)? {
        return Err(invalid(&msg));
    }
    let own_dir = root.join("state").join(local_device_id);
    match store_io::reject_reparse(&own_dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
        Ok(()) => {}
    }
    let store_dirs = match fs::read_dir(&own_dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(incompatible()),
        Ok(iter) => iter,
    };
    for store_entry in store_dirs {
        let store_path = store_entry.map_err(|_| incompatible())?.path();
        store_io::reject_reparse(&store_path).map_err(|_| incompatible())?;
        if !store_path.is_dir() {
            continue;
        }
        let (mut seen, mut total) = (0usize, 0u64);
        for file_entry in fs::read_dir(&store_path).map_err(|_| incompatible())? {
            let file_path = file_entry.map_err(|_| incompatible())?.path();
            if file_path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            seen += 1;
            if seen > super::file_reads::ENTRIES_MAX {
                return Err(incompatible());
            }
            let bytes = read_bounded_uncached(&file_path, super::file_reads::JOURNAL_MAX)
                .map_err(|_| incompatible())?;
            total = total
                .checked_add(bytes.len() as u64)
                .filter(|n| *n <= super::file_reads::STORE_MAX)
                .ok_or_else(incompatible)?;
            let rel = file_path
                .strip_prefix(root)
                .map_err(|_| incompatible())?
                .to_string_lossy()
                .replace('\\', "/");
            if roster.pinned_v2.get(&rel) != Some(&blake3::hash(&bytes).to_hex().to_string())
                || !super::sync_state::is_valid_v2_journal(&bytes, local_device_id)
            {
                return Err(incompatible());
            }
        }
    }
    Ok(())
}

/// Verifies an incoming pairing invite and produces a signed join request for this device.
pub fn prepare_join_request(root: &Path, invite: &PairingInvite) -> io::Result<JoinRequest> {
    let _lock = trust_lock(root)?;
    if is_enrolled(root)? {
        return Err(invalid("Already enrolled in a workspace"));
    }
    let roster = verify_invite(invite)?;
    let settings = DeviceSettings::load_in(root)?;
    reject_incompatible_local_state(root, &settings.id, &roster)?;
    let pending = root.join(PENDING_IDENTITY);
    let identity = if pending.try_exists()? {
        Identity::from_protected(&store_io::read_bounded(&pending, MAX_IDENTITY_BYTES)?)
            .map_err(|_| invalid("Pending device identity is corrupt"))?
    } else {
        let id = Identity::generate();
        store_io::publish(
            &pending,
            &id.protect_bytes()
                .map_err(|_| invalid("Could not protect pending device identity"))?,
        )?;
        id
    };
    let public_key = hex::encode(identity.public());
    let payload = domain_json(
        b"sidenote-pair-join-v3\0",
        &(
            invite.workspace_id,
            &settings.id,
            &public_key,
            &invite.nonce,
        ),
    )?;
    Ok(JoinRequest {
        workspace_id: invite.workspace_id,
        device_id: settings.id,
        public_key,
        nonce: invite.nonce.clone(),
        signature: hex::encode(identity.sign(&payload)),
    })
}

fn saved_join_add(invite: &PairingInvite, request: &JoinRequest, trust: &LoadedTrust) -> bool {
    let Some((add, prefix)) = trust.file.roster.split_last() else {
        return false;
    };
    prefix == invite.roster.as_slice()
        && matches!(add.action, RosterAction::Add)
        && add.author_device_id == trust.file.local_device_id
        && add.target_device_id == request.device_id
        && add.target_public_key.as_deref() == Some(request.public_key.as_str())
}

/// Verifies a fresh join request on an active device and appends the new member to the roster.
pub fn approve_join_request(
    root: &Path,
    invite: &PairingInvite,
    request: &JoinRequest,
) -> io::Result<PairingGrant> {
    let _lock = trust_lock(root)?;
    let mut trust = load_required(root)?;
    if !trust.is_local_active() {
        return Err(invalid("Only an active device can approve pairing"));
    }
    let _ = verify_invite(invite)?;
    if invite.workspace_id != trust.file.workspace_id
        || invite.sponsor_device_id != trust.file.local_device_id
        || request.workspace_id != trust.file.workspace_id
        || request.nonce != invite.nonce
        || !device::valid_id(&request.device_id)
    {
        return Err(invalid("Stale, replayed, or mismatched pairing request"));
    }
    let req_key = decode_hex::<32>(&request.public_key, "joiner public key")?;
    let req_sig = decode_hex::<64>(&request.signature, "joiner signature")?;
    let payload = domain_json(
        b"sidenote-pair-join-v3\0",
        &(
            request.workspace_id,
            &request.device_id,
            &request.public_key,
            &request.nonce,
        ),
    )?;
    verify(&req_key, &payload, &req_sig)
        .map_err(|_| invalid("Invalid pairing join request signature"))?;
    if invite.roster != trust.file.roster {
        if !saved_join_add(invite, request, &trust) {
            return Err(invalid("Stale, replayed, or mismatched pairing request"));
        }
        // The earlier save may not be durable yet, and the joiner relies on this Add.
        trust.file.save(root)?;
        return Ok(PairingGrant {
            workspace_id: trust.file.workspace_id,
            nonce: invite.nonce.clone(),
            joined_device_id: request.device_id.clone(),
            joined_public_key: request.public_key.clone(),
            roster: trust.file.roster.clone(),
        });
    }
    let add = RosterEvent {
        workspace_id: trust.file.workspace_id,
        seq: trust.roster.seq + 1,
        epoch: trust.roster.epoch,
        prev_hash: Some(trust.roster.head_hash.clone()),
        action: RosterAction::Add,
        author_device_id: trust.file.local_device_id.clone(),
        target_device_id: request.device_id.clone(),
        target_public_key: Some(request.public_key.clone()),
        pinned_history: BTreeMap::new(),
        at: 0,
        signature: String::new(),
    }
    .signed(&trust.identity)?;
    let mut updated = trust.file.roster.clone();
    updated.push(add);
    trust.roster = verify_roster_advance(&trust.file.roster, &updated)?;
    trust.file.sync_head(&trust.roster, updated.clone());
    trust.file.save(root)?;
    Ok(PairingGrant {
        workspace_id: trust.file.workspace_id,
        nonce: invite.nonce.clone(),
        joined_device_id: request.device_id.clone(),
        joined_public_key: request.public_key.clone(),
        roster: updated,
    })
}

/// Completes pairing on the joining device, adopting the sponsor's workspace UUID.
pub fn accept_pairing_grant(
    root: &Path,
    invite: &PairingInvite,
    grant: &PairingGrant,
) -> io::Result<Id<Workspace>> {
    let _lock = trust_lock(root)?;
    if is_enrolled(root)? {
        return Err(invalid("Already enrolled in a workspace"));
    }
    let _ = verify_invite(invite)?;
    let settings = DeviceSettings::load_in(root)?;
    let pending = root.join(PENDING_IDENTITY);
    let protected = store_io::read_bounded(&pending, MAX_IDENTITY_BYTES)
        .map_err(|_| invalid("Pending pairing identity is missing"))?;
    let local_pub = Identity::from_protected(&protected)
        .map_err(|_| invalid("Pending pairing identity is corrupt"))?
        .public();
    if grant.workspace_id != invite.workspace_id
        || grant.nonce != invite.nonce
        || grant.joined_device_id != settings.id
        || decode_hex::<32>(&grant.joined_public_key, "grant public key")? != local_pub
    {
        return Err(invalid("Pairing grant does not match pending join"));
    }
    let roster = verify_roster_advance(&invite.roster, &grant.roster)?;
    if roster.active.get(&settings.id) != Some(&local_pub) {
        return Err(invalid("Joined device key not active in granted roster"));
    }
    reject_incompatible_local_state(root, &settings.id, &roster)?;
    let file = TrustFile::from_roster(
        grant.workspace_id,
        settings.id,
        &roster,
        grant.roster.clone(),
    );
    activate_enrollment(root, &file, &protected)?;
    let _ = fs::remove_file(&pending);
    if let Some(dir) = pending.parent() {
        let _ = fs::remove_dir(dir);
    }
    Ok(grant.workspace_id)
}

/// Derives the content-addressed path under `state/retained-v1/` for a lowercase BLAKE3 hex digest.
pub(super) fn retained_blob_path(root: &Path, digest: &str) -> io::Result<std::path::PathBuf> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(invalid("Invalid retained journal digest"));
    }
    Ok(root
        .join(RETAINED_DIR)
        .join(&digest[..2])
        .join(format!("{digest}.blob")))
}

fn capture_retained_blob(root: &Path, digest: &str, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() as u64 > super::file_reads::JOURNAL_MAX {
        return Err(invalid("Retained journal exceeds size limit"));
    }
    let path = retained_blob_path(root, digest)?;
    let reused = if path.try_exists()? {
        true
    } else {
        match store_io::publish(&path, bytes) {
            Ok(()) => false,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => true,
            Err(err) => return Err(err),
        }
    };
    let read_back = read_bounded_uncached(&path, super::file_reads::JOURNAL_MAX)?;
    if read_back != bytes || blake3::hash(&read_back).to_hex().to_string() != digest {
        return Err(invalid("Retained journal blob verification failed"));
    }
    if reused {
        store_io::sync_parent(&path)?;
    }
    Ok(())
}

/// Revokes an active device and signs the exact pre-revocation v3 and genesis-pinned v2 hashes to preserve.
pub fn revoke_device(root: &Path, target_device_id: &str) -> io::Result<Vec<RosterEvent>> {
    let _lock = trust_lock(root)?;
    let mut trust = load_required(root)?;
    if !trust.is_local_active() {
        return Err(invalid("Only an active device can revoke another device"));
    }
    if !trust.roster.active.contains_key(target_device_id) {
        return Err(invalid("Target device is not active"));
    }
    let pinned_history = super::sync_state::collect_v3_pins_for_device(
        root,
        &trust,
        target_device_id,
        |_, bytes, digest| capture_retained_blob(root, digest, bytes),
    )?;
    let epoch = trust
        .roster
        .epoch
        .checked_add(1)
        .ok_or_else(|| invalid("Roster epoch overflow"))?;
    let revoke = RosterEvent {
        workspace_id: trust.file.workspace_id,
        seq: trust.roster.seq + 1,
        epoch,
        prev_hash: Some(trust.roster.head_hash.clone()),
        action: RosterAction::Revoke,
        author_device_id: trust.file.local_device_id.clone(),
        target_device_id: target_device_id.to_owned(),
        target_public_key: None,
        pinned_history,
        at: 0,
        signature: String::new(),
    }
    .signed(&trust.identity)?;
    let mut updated = trust.file.roster.clone();
    updated.push(revoke);
    trust.roster = verify_roster_advance(&trust.file.roster, &updated)?;
    trust.file.sync_head(&trust.roster, updated.clone());
    trust.file.save(root)?;
    Ok(updated)
}

/// Applies an authenticated roster update; signed revoke pins live in the verified roster.
pub fn apply_roster_update(root: &Path, incoming: &[RosterEvent]) -> io::Result<VerifiedRoster> {
    let _lock = trust_lock(root)?;
    let mut trust = load_required(root)?;
    let next = verify_roster_advance(&trust.file.roster, incoming)?;
    trust.roster = next.clone();
    trust.file.sync_head(&trust.roster, incoming.to_vec());
    trust.file.save(root)?;
    Ok(next)
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivationStep {
    StageIdentity,
    StageTrust,
    PublishIdentity,
    PublishTrust,
    PublishMarker,
}

#[cfg(test)]
mod activation_fault {
    use super::ActivationStep;
    use std::{cell::Cell, io};

    thread_local! {
        static FAULT: Cell<Option<ActivationStep>> = const { Cell::new(None) };
    }

    pub(super) fn arm(step: ActivationStep) {
        FAULT.set(Some(step));
    }

    pub(super) fn check(step: ActivationStep) -> io::Result<()> {
        if FAULT.get() == Some(step) {
            FAULT.set(None);
            return Err(io::Error::other(format!(
                "simulated activation fault at {step:?}"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_STEPS: [ActivationStep; 5] = [
        ActivationStep::StageIdentity,
        ActivationStep::StageTrust,
        ActivationStep::PublishIdentity,
        ActivationStep::PublishTrust,
        ActivationStep::PublishMarker,
    ];

    #[test]
    fn enroll_recovers_after_fault_at_every_activation_step() -> io::Result<()> {
        for step in ALL_STEPS {
            let root = tempfile::tempdir()?;
            activation_fault::arm(step);
            let err = enroll(root.path()).unwrap_err();
            assert!(
                err.to_string().contains("simulated activation fault"),
                "{step:?}: {err}"
            );
            if step == ActivationStep::PublishMarker {
                assert!(is_enrolled(root.path())?, "{step:?}");
                let loaded = load_required(root.path())?;
                assert!(loaded.is_local_active(), "{step:?}");
                assert!(enroll(root.path()).is_err(), "{step:?}");
            } else {
                assert!(!is_enrolled(root.path())?, "{step:?}");
                assert!(load_if_enrolled(root.path())?.is_none(), "{step:?}");
                let ws = enroll(root.path())?;
                assert!(is_enrolled(root.path())?, "{step:?}");
                let loaded = load_required(root.path())?;
                assert_eq!(loaded.workspace_id(), ws, "{step:?}");
                assert!(loaded.is_local_active(), "{step:?}");
                assert!(!root.path().join(STAGING_DIR).exists(), "{step:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn accept_pairing_grant_recovers_after_fault_at_every_activation_step() -> io::Result<()> {
        for step in ALL_STEPS {
            let sponsor = tempfile::tempdir()?;
            let joiner = tempfile::tempdir()?;
            let ws = enroll(sponsor.path())?;
            let invite = create_pairing_invite(sponsor.path())?;
            let request = prepare_join_request(joiner.path(), &invite)?;
            let grant = approve_join_request(sponsor.path(), &invite, &request)?;
            activation_fault::arm(step);
            let err = accept_pairing_grant(joiner.path(), &invite, &grant).unwrap_err();
            assert!(
                err.to_string().contains("simulated activation fault"),
                "{step:?}: {err}"
            );
            if step == ActivationStep::PublishMarker {
                assert!(is_enrolled(joiner.path())?, "{step:?}");
                let loaded = load_required(joiner.path())?;
                assert_eq!(loaded.workspace_id(), ws, "{step:?}");
                assert!(loaded.is_local_active(), "{step:?}");
                assert!(accept_pairing_grant(joiner.path(), &invite, &grant).is_err());
            } else {
                assert!(!is_enrolled(joiner.path())?, "{step:?}");
                assert!(load_if_enrolled(joiner.path())?.is_none(), "{step:?}");
                assert!(joiner.path().join(PENDING_IDENTITY).exists(), "{step:?}");
                let joined_ws = accept_pairing_grant(joiner.path(), &invite, &grant)?;
                assert_eq!(joined_ws, ws, "{step:?}");
                assert!(is_enrolled(joiner.path())?, "{step:?}");
                let loaded = load_required(joiner.path())?;
                assert_eq!(loaded.workspace_id(), ws, "{step:?}");
                assert!(loaded.is_local_active(), "{step:?}");
                assert!(!joiner.path().join(PENDING_IDENTITY).exists(), "{step:?}");
                assert!(!joiner.path().join(STAGING_DIR).exists(), "{step:?}");
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn approve_join_request_retry_after_parent_sync_fault_returns_saved_grant() -> io::Result<()> {
        let sponsor = tempfile::tempdir()?;
        let joiner = tempfile::tempdir()?;
        let ws = enroll(sponsor.path())?;
        let invite = create_pairing_invite(sponsor.path())?;
        let request = prepare_join_request(joiner.path(), &invite)?;
        for _ in 0..2 {
            store_io::REPLACE_PARENT_SYNC.set(Some(Box::new(|_| {
                Err(io::Error::from_raw_os_error(libc::EIO))
            })));
            let err = approve_join_request(sponsor.path(), &invite, &request).unwrap_err();
            assert!(store_io::is_written_not_durable(&err), "{err}");
            assert!(store_io::REPLACE_PARENT_SYNC.take().is_none());
        }

        let grant = approve_join_request(sponsor.path(), &invite, &request)?;
        let again = approve_join_request(sponsor.path(), &invite, &request)?;
        assert_eq!(grant, again);
        assert_eq!(grant.workspace_id, ws);
        assert_eq!(grant.nonce, invite.nonce);
        assert_eq!(grant.joined_device_id, request.device_id);
        assert_eq!(grant.joined_public_key, request.public_key);
        assert_eq!(grant.roster.len(), invite.roster.len() + 1);
        assert!(grant.roster.starts_with(&invite.roster));
        assert_eq!(
            grant
                .roster
                .iter()
                .filter(|event| matches!(&event.action, RosterAction::Add))
                .count(),
            1
        );
        assert_eq!(load_required(sponsor.path())?.events(), grant.roster);
        assert_eq!(accept_pairing_grant(joiner.path(), &invite, &grant)?, ws);
        Ok(())
    }

    #[test]
    fn approve_join_request_retry_refuses_different_key() -> io::Result<()> {
        let sponsor = tempfile::tempdir()?;
        let joiner = tempfile::tempdir()?;
        let _ = enroll(sponsor.path())?;
        let invite = create_pairing_invite(sponsor.path())?;
        let request = prepare_join_request(joiner.path(), &invite)?;
        let _ = approve_join_request(sponsor.path(), &invite, &request)?;

        let replacement = Identity::generate();
        let mut altered = request.clone();
        altered.public_key = hex::encode(replacement.public());
        let payload = domain_json(
            b"sidenote-pair-join-v3\0",
            &(
                altered.workspace_id,
                &altered.device_id,
                &altered.public_key,
                &altered.nonce,
            ),
        )?;
        altered.signature = hex::encode(replacement.sign(&payload));
        let err = approve_join_request(sponsor.path(), &invite, &altered).unwrap_err();
        assert!(
            err.to_string()
                .contains("Stale, replayed, or mismatched pairing request"),
            "{err}"
        );
        assert_eq!(
            load_required(sponsor.path())?.events().len(),
            invite.roster.len() + 1
        );
        Ok(())
    }

    #[test]
    fn approve_join_request_retry_refuses_after_later_roster_change() -> io::Result<()> {
        let sponsor = tempfile::tempdir()?;
        let joiner = tempfile::tempdir()?;
        let later = tempfile::tempdir()?;
        let _ = enroll(sponsor.path())?;
        let invite = create_pairing_invite(sponsor.path())?;
        let request = prepare_join_request(joiner.path(), &invite)?;
        let _ = approve_join_request(sponsor.path(), &invite, &request)?;

        let later_invite = create_pairing_invite(sponsor.path())?;
        let later_request = prepare_join_request(later.path(), &later_invite)?;
        let _ = approve_join_request(sponsor.path(), &later_invite, &later_request)?;
        let err = approve_join_request(sponsor.path(), &invite, &request).unwrap_err();
        assert!(
            err.to_string()
                .contains("Stale, replayed, or mismatched pairing request"),
            "{err}"
        );
        assert_eq!(
            load_required(sponsor.path())?.events().len(),
            invite.roster.len() + 2
        );
        Ok(())
    }

    #[test]
    fn bare_directory_and_partial_staging_are_not_enrolled() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join(TRUST_DIR))?;
        assert!(!is_enrolled(root.path())?);
        assert!(load_if_enrolled(root.path())?.is_none());

        fs::create_dir_all(root.path().join(STAGING_DIR))?;
        fs::write(root.path().join(STAGED_IDENTITY_PATH), b"partial")?;
        assert!(!is_enrolled(root.path())?);
        assert!(load_if_enrolled(root.path())?.is_none());

        fs::write(root.path().join(IDENTITY_PATH), b"orphan-identity")?;
        assert!(!is_enrolled(root.path())?);
        assert!(load_if_enrolled(root.path())?.is_none());

        let ws = enroll(root.path())?;
        assert!(is_enrolled(root.path())?);
        assert_eq!(load_required(root.path())?.workspace_id(), ws);
        assert!(!root.path().join(STAGING_DIR).exists());
        Ok(())
    }

    #[test]
    fn damaged_activated_trust_fails_closed_without_v2_downgrade() -> io::Result<()> {
        type DamageFn = fn(&Path) -> io::Result<()>;
        let cases: [(&str, DamageFn); 5] = [
            ("corrupt_trust", |root| {
                fs::write(root.join(TRUST_PATH), b"{corrupt")
            }),
            ("missing_trust", |root| {
                fs::remove_file(root.join(TRUST_PATH))
            }),
            ("corrupt_identity", |root| {
                fs::write(root.join(IDENTITY_PATH), b"bad-key")
            }),
            ("missing_trust_dir", |root| {
                fs::remove_dir_all(root.join(TRUST_DIR))
            }),
            ("corrupt_marker", |root| {
                fs::write(root.join(ACTIVATION_PATH), b"{corrupt")
            }),
        ];
        for (name, damage) in cases {
            let root = tempfile::tempdir()?;
            let _ = enroll(root.path())?;
            damage(root.path())?;
            assert!(is_enrolled(root.path())?, "{name}");
            assert!(load_if_enrolled(root.path()).is_err(), "{name}");
            assert!(enroll(root.path()).is_err(), "{name}");
        }
        Ok(())
    }

    #[test]
    fn trust_state_over_max_bytes_fails_with_distinct_error() -> io::Result<()> {
        let workspace_id = Id::<Workspace>::new_v7();
        let identity = Identity::generate();
        let dev = "a".repeat(32);
        let store_hash = "b".repeat(64);
        let digest = "c".repeat(64);
        let mut pinned_history = BTreeMap::new();
        for index in 0..22_000usize {
            let rel = format!("state/{dev}/{store_hash}/{index:032x}.json");
            pinned_history.insert(rel, digest.clone());
        }
        let events = vec![
            RosterEvent {
                workspace_id,
                seq: 0,
                epoch: 0,
                prev_hash: None,
                action: RosterAction::Genesis,
                author_device_id: dev.clone(),
                target_device_id: dev.clone(),
                target_public_key: Some(hex::encode(identity.public())),
                pinned_history,
                at: 0,
                signature: String::new(),
            }
            .signed(&identity)?,
        ];
        let err = verify_roster(Some(workspace_id), &events).unwrap_err();
        assert!(
            err.to_string()
                .contains("Workspace trust state exceeds 4 MiB limit"),
            "{err}"
        );
        let file = TrustFile {
            version: TRUST_VERSION,
            workspace_id,
            local_device_id: dev,
            genesis_hash: "0".repeat(64),
            roster_head_hash: "0".repeat(64),
            roster_seq: 0,
            roster_epoch: 0,
            roster: events,
        };
        let enc_err = file.encoded().unwrap_err();
        assert!(
            enc_err
                .to_string()
                .contains("Workspace trust state exceeds 4 MiB limit"),
            "{enc_err}"
        );
        Ok(())
    }
}
