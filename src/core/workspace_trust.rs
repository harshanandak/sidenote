//! Opt-in per-workspace enrollment, device pairing, and revocable Ed25519 rosters.
//!
//! Legacy installations without `local/sync-trust` stay on local unsigned v2 journals.
//! Enrolled installations persist a unique [`Id<Workspace>`] and keep the platform-protected
//! device signing key strictly under `local/sync-trust/` so key material is never synced.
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
    path::{Path, PathBuf},
};

/// Directory under the state root holding local-only trust state and protected key material.
pub const TRUST_DIR: &str = "local/sync-trust";
const PENDING_DIR: &str = "local/sync-trust-pending";
const TRUST_FILE: &str = "trust.json";
const IDENTITY_FILE: &str = "device-identity.bin";
const TRUST_VERSION: u32 = 1;
const MAX_TRUST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_IDENTITY_BYTES: u64 = 64 * 1024;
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
    /// Revokes an active device key and advances the roster epoch.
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
    /// Informational timestamp only; never used to order revocation acceptance.
    pub at: u64,
    pub signature: String,
}

impl RosterEvent {
    fn signing_bytes(&self) -> io::Result<Vec<u8>> {
        let mut out = b"sidenote-roster-v3\0".to_vec();
        serde_json::to_writer(
            &mut out,
            &(
                self.workspace_id,
                self.seq,
                self.epoch,
                &self.prev_hash,
                &self.action,
                &self.author_device_id,
                &self.target_device_id,
                &self.target_public_key,
                self.at,
            ),
        )?;
        Ok(out)
    }

    /// Returns the BLAKE3 hash of this event's canonical signed payload.
    pub fn event_hash(&self) -> io::Result<String> {
        Ok(blake3::hash(&self.signing_bytes()?).to_hex().to_string())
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
    pinned_v2: BTreeMap<String, String>,
    pinned_revoked_v3: BTreeMap<String, String>,
}

/// Verified trust handle loaded from `local/sync-trust/`.
pub struct LoadedTrust {
    pub workspace_id: Id<Workspace>,
    pub local_device_id: String,
    pub roster: VerifiedRoster,
    pub events: Vec<RosterEvent>,
    pub pinned_v2: BTreeMap<String, String>,
    pub pinned_revoked_v3: BTreeMap<String, String>,
    identity: Identity,
}

impl LoadedTrust {
    /// Returns true if this device is currently active in the workspace roster.
    pub fn is_local_active(&self) -> bool {
        self.roster
            .active
            .get(&self.local_device_id)
            .is_some_and(|key| *key == self.identity.public())
    }

    /// Returns this device's Ed25519 public key.
    pub fn local_public_key(&self) -> [u8; 32] {
        self.identity.public()
    }

    /// Signs a v3 journal payload; refuses to sign when the local device is not active.
    pub fn sign_journal_v3(&self, signing_bytes: &[u8]) -> io::Result<String> {
        if !self.is_local_active() {
            return Err(invalid(
                "Local device is not active in the workspace roster",
            ));
        }
        Ok(hex::encode(self.identity.sign(signing_bytes)))
    }

    /// Verifies a v3 journal against workspace binding, roster status, and pinned pre-revocation hashes.
    #[allow(clippy::too_many_arguments)]
    pub fn verify_journal_v3(
        &self,
        owner: &str,
        workspace_id: Id<Workspace>,
        device_id: &str,
        rel_path: &str,
        raw_bytes: &[u8],
        signing_bytes: &[u8],
        signature_hex: &str,
    ) -> io::Result<()> {
        if workspace_id != self.workspace_id {
            return Err(invalid("Journal workspace does not match local enrollment"));
        }
        if device_id != owner {
            return Err(invalid("Journal author does not match owning folder"));
        }
        let signature = decode_bytes::<64>(signature_hex, "journal signature")?;
        if let Some(key) = self.roster.active.get(device_id) {
            return verify(key, signing_bytes, &signature)
                .map_err(|_| invalid("Invalid v3 journal signature"));
        }
        if let Some(key) = self.roster.revoked.get(device_id) {
            let expected = blake3::hash(raw_bytes).to_hex().to_string();
            if self.pinned_revoked_v3.get(rel_path) != Some(&expected) {
                return Err(invalid(
                    "Journal from revoked device was not previously accepted",
                ));
            }
            return verify(key, signing_bytes, &signature)
                .map_err(|_| invalid("Invalid historical v3 journal signature"));
        }
        Err(invalid("Unknown device not present in workspace roster"))
    }

    /// Verifies an unsigned v2 journal against the exact bytes pinned at enrollment.
    pub fn verify_pinned_v2(&self, rel_path: &str, raw_bytes: &[u8]) -> io::Result<()> {
        let actual = blake3::hash(raw_bytes).to_hex().to_string();
        if self.pinned_v2.get(rel_path) == Some(&actual) {
            Ok(())
        } else {
            Err(invalid(
                "Unseen or modified unsigned v2 journal rejected for enrolled workspace",
            ))
        }
    }
}

fn trust_dir(root: &Path) -> PathBuf {
    root.join(TRUST_DIR)
}

fn trust_file_path(root: &Path) -> PathBuf {
    trust_dir(root).join(TRUST_FILE)
}

fn identity_file_path(root: &Path) -> PathBuf {
    trust_dir(root).join(IDENTITY_FILE)
}

fn pending_identity_path(root: &Path) -> PathBuf {
    root.join(PENDING_DIR).join(IDENTITY_FILE)
}

fn trust_lock(root: &Path) -> io::Result<fs::File> {
    store_io::lock(&root.join("local/locks/sync-trust.lock"))
}

fn decode_bytes<const N: usize>(value: &str, label: &str) -> io::Result<[u8; N]> {
    let bytes = hex::decode(value).map_err(|_| invalid(&format!("Invalid hex for {label}")))?;
    bytes
        .as_slice()
        .try_into()
        .map_err(|_| invalid(&format!("Invalid length for {label}")))
}

fn now_unix_nanos() -> io::Result<u64> {
    let now = chrono::Utc::now()
        .timestamp_nanos_opt()
        .ok_or_else(|| invalid("Invalid clock"))?;
    u64::try_from(now).map_err(|_| invalid("Invalid clock"))
}

fn invite_signing_bytes(
    workspace_id: Id<Workspace>,
    sponsor_device_id: &str,
    sponsor_public_key: &str,
    nonce: &str,
    roster_head_hash: &str,
) -> io::Result<Vec<u8>> {
    let mut out = b"sidenote-pair-invite-v3\0".to_vec();
    serde_json::to_writer(
        &mut out,
        &(
            workspace_id,
            sponsor_device_id,
            sponsor_public_key,
            nonce,
            roster_head_hash,
        ),
    )?;
    Ok(out)
}

fn join_signing_bytes(
    workspace_id: Id<Workspace>,
    device_id: &str,
    public_key: &str,
    nonce: &str,
) -> io::Result<Vec<u8>> {
    let mut out = b"sidenote-pair-join-v3\0".to_vec();
    serde_json::to_writer(&mut out, &(workspace_id, device_id, public_key, nonce))?;
    Ok(out)
}

/// Validates a complete workspace roster chain from genesis.
pub fn verify_roster(
    expected_workspace: Option<Id<Workspace>>,
    events: &[RosterEvent],
) -> io::Result<VerifiedRoster> {
    if events.is_empty() || events.len() > MAX_ROSTER_EVENTS {
        return Err(invalid("Invalid workspace roster size"));
    }
    let workspace_id = events[0].workspace_id;
    if workspace_id == PERSONAL_WORKSPACE_ID {
        return Err(invalid(
            "Enrolled workspace must not reuse the legacy personal workspace id",
        ));
    }
    if expected_workspace.is_some_and(|expected| expected != workspace_id) {
        return Err(invalid("Roster workspace does not match expected id"));
    }

    let mut active: BTreeMap<String, [u8; 32]> = BTreeMap::new();
    let mut revoked: BTreeMap<String, [u8; 32]> = BTreeMap::new();
    let mut used_keys: BTreeSet<[u8; 32]> = BTreeSet::new();
    let mut prev_hash: Option<String> = None;
    let mut genesis_hash = String::new();
    let mut current_epoch = 0u64;

    for (index, event) in events.iter().enumerate() {
        let seq = u64::try_from(index).map_err(|_| invalid("Roster sequence overflow"))?;
        if event.workspace_id != workspace_id
            || event.seq != seq
            || !device::valid_id(&event.author_device_id)
            || !device::valid_id(&event.target_device_id)
            || event.prev_hash != prev_hash
        {
            return Err(invalid("Invalid roster event link or metadata"));
        }
        let payload = event.signing_bytes()?;
        let signature = decode_bytes::<64>(&event.signature, "roster signature")?;
        let current_hash = blake3::hash(&payload).to_hex().to_string();

        match event.action {
            RosterAction::Genesis => {
                if index != 0
                    || event.epoch != 0
                    || event.author_device_id != event.target_device_id
                {
                    return Err(invalid("Invalid roster genesis event"));
                }
                let key_hex = event
                    .target_public_key
                    .as_deref()
                    .ok_or_else(|| invalid("Genesis missing target public key"))?;
                let key = decode_bytes::<32>(key_hex, "genesis public key")?;
                verify(&key, &payload, &signature)
                    .map_err(|_| invalid("Invalid roster genesis signature"))?;
                active.insert(event.target_device_id.clone(), key);
                used_keys.insert(key);
                genesis_hash = current_hash.clone();
            }
            RosterAction::Add => {
                if index == 0 || event.epoch != current_epoch {
                    return Err(invalid("Invalid roster add epoch or position"));
                }
                let author_key = active
                    .get(&event.author_device_id)
                    .ok_or_else(|| invalid("Roster add author is not active"))?;
                verify(author_key, &payload, &signature)
                    .map_err(|_| invalid("Invalid roster add signature"))?;
                if active.contains_key(&event.target_device_id)
                    || revoked.contains_key(&event.target_device_id)
                {
                    return Err(invalid("Duplicate or previously revoked roster device"));
                }
                if active.len() >= MAX_ACTIVE_DEVICES {
                    return Err(invalid("Workspace active device limit exceeded"));
                }
                let key_hex = event
                    .target_public_key
                    .as_deref()
                    .ok_or_else(|| invalid("Add event missing target public key"))?;
                let key = decode_bytes::<32>(key_hex, "target public key")?;
                if !used_keys.insert(key) {
                    return Err(invalid("Roster public key cannot be reused"));
                }
                active.insert(event.target_device_id.clone(), key);
            }
            RosterAction::Revoke => {
                let next_epoch = current_epoch
                    .checked_add(1)
                    .ok_or_else(|| invalid("Roster epoch overflow"))?;
                if index == 0 || event.epoch != next_epoch || event.target_public_key.is_some() {
                    return Err(invalid("Invalid roster revoke event"));
                }
                let author_key = active
                    .get(&event.author_device_id)
                    .ok_or_else(|| invalid("Roster revoke author is not active"))?;
                verify(author_key, &payload, &signature)
                    .map_err(|_| invalid("Invalid roster revoke signature"))?;
                if active.len() <= 1 {
                    return Err(invalid("Cannot revoke the last active workspace device"));
                }
                let removed = active
                    .remove(&event.target_device_id)
                    .ok_or_else(|| invalid("Cannot revoke an inactive or unknown device"))?;
                revoked.insert(event.target_device_id.clone(), removed);
                current_epoch = next_epoch;
            }
        }
        prev_hash = Some(current_hash);
    }

    Ok(VerifiedRoster {
        workspace_id,
        genesis_hash,
        head_hash: prev_hash.ok_or_else(|| invalid("Missing roster head hash"))?,
        seq: (events.len() - 1) as u64,
        epoch: current_epoch,
        active,
        revoked,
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

/// Returns true if any enrolled trust artifact exists under the state root.
pub fn is_enrolled(root: &Path) -> io::Result<bool> {
    Ok(trust_dir(root).try_exists()?
        || trust_file_path(root).try_exists()?
        || identity_file_path(root).try_exists()?)
}

/// Loads and verifies workspace trust when enrolled, returning `Ok(None)` in legacy mode.
pub fn load_if_enrolled(root: &Path) -> io::Result<Option<LoadedTrust>> {
    if !is_enrolled(root)? {
        return Ok(None);
    }
    Ok(Some(load_required(root)?))
}

/// Loads and strictly verifies workspace trust, failing closed on missing or corrupt state.
pub fn load_required(root: &Path) -> io::Result<LoadedTrust> {
    let trust_bytes = store_io::read_bounded(&trust_file_path(root), MAX_TRUST_BYTES)
        .map_err(|_| invalid("Workspace trust state is missing or unreadable"))?;
    let file: TrustFile = serde_json::from_slice(&trust_bytes)
        .map_err(|_| invalid("Workspace trust state is corrupt"))?;
    if file.version != TRUST_VERSION || !device::valid_id(&file.local_device_id) {
        return Err(invalid("Invalid workspace trust version or device id"));
    }
    let settings = DeviceSettings::read_in(root)?;
    if !settings.id.is_empty() && settings.id != file.local_device_id {
        return Err(invalid("Local device id does not match workspace trust"));
    }
    let roster = verify_roster(Some(file.workspace_id), &file.roster)?;
    if roster.genesis_hash != file.genesis_hash
        || roster.head_hash != file.roster_head_hash
        || roster.seq != file.roster_seq
        || roster.epoch != file.roster_epoch
    {
        return Err(invalid("Workspace trust metadata does not match roster"));
    }
    let id_bytes = store_io::read_bounded(&identity_file_path(root), MAX_IDENTITY_BYTES)
        .map_err(|_| invalid("Local protected device identity is missing or unreadable"))?;
    let identity = Identity::from_protected(&id_bytes)
        .map_err(|_| invalid("Local protected device identity is corrupt"))?;
    let expected_key = roster
        .active
        .get(&file.local_device_id)
        .or_else(|| roster.revoked.get(&file.local_device_id))
        .ok_or_else(|| invalid("Local device key is absent from workspace roster"))?;
    if *expected_key != identity.public() {
        return Err(invalid(
            "Local protected device identity does not match workspace roster",
        ));
    }
    Ok(LoadedTrust {
        workspace_id: file.workspace_id,
        local_device_id: file.local_device_id,
        roster,
        events: file.roster,
        pinned_v2: file.pinned_v2,
        pinned_revoked_v3: file.pinned_revoked_v3,
        identity,
    })
}

fn write_trust_file(
    root: &Path,
    workspace_id: Id<Workspace>,
    local_device_id: &str,
    roster: &VerifiedRoster,
    events: &[RosterEvent],
    pinned_v2: &BTreeMap<String, String>,
    pinned_revoked_v3: &BTreeMap<String, String>,
) -> io::Result<()> {
    let file = TrustFile {
        version: TRUST_VERSION,
        workspace_id,
        local_device_id: local_device_id.to_owned(),
        genesis_hash: roster.genesis_hash.clone(),
        roster_head_hash: roster.head_hash.clone(),
        roster_seq: roster.seq,
        roster_epoch: roster.epoch,
        roster: events.to_vec(),
        pinned_v2: pinned_v2.clone(),
        pinned_revoked_v3: pinned_revoked_v3.clone(),
    };
    let bytes = serde_json::to_vec(&file)?;
    if bytes.len() as u64 > MAX_TRUST_BYTES {
        return Err(invalid("Workspace trust state exceeds size limit"));
    }
    store_io::publish(&trust_file_path(root), &bytes)
}

/// Scans existing v2 journal files under `state/` and pins their exact relative path and BLAKE3 hash.
pub fn scan_v2_pins(root: &Path) -> io::Result<BTreeMap<String, String>> {
    let mut pins = BTreeMap::new();
    let state_dir = root.join("state");
    if !state_dir.try_exists()? {
        return Ok(pins);
    }
    for owner in super::file_reads::entries(&state_dir)? {
        let name = owner.file_name().to_string_lossy().into_owned();
        if !device::valid_id(&name) || !super::file_reads::directory(&owner.path()) {
            continue;
        }
        for store_entry in super::file_reads::entries(&owner.path())? {
            if !super::file_reads::directory(&store_entry.path()) {
                continue;
            }
            for file_entry in super::file_reads::entries(&store_entry.path())? {
                if file_entry
                    .path()
                    .extension()
                    .is_none_or(|ext| ext != "json")
                {
                    continue;
                }
                let bytes =
                    store_io::read_bounded(&file_entry.path(), super::file_reads::JOURNAL_MAX)?;
                let rel = file_entry
                    .path()
                    .strip_prefix(root)
                    .map_err(|_| invalid("Invalid v2 pin path"))?
                    .to_string_lossy()
                    .replace('\\', "/");
                pins.insert(rel, blake3::hash(&bytes).to_hex().to_string());
            }
        }
    }
    Ok(pins)
}

/// Opts this installation into a new unique workspace UUID with a signed roster and protected key.
pub fn enroll(root: &Path) -> io::Result<Id<Workspace>> {
    let _lock = trust_lock(root)?;
    if is_enrolled(root)? {
        return Err(invalid("Workspace trust is already enrolled"));
    }
    let settings = DeviceSettings::load_in(root)?;
    let workspace_id = Id::<Workspace>::new_v7();
    let identity = Identity::generate();
    let protected = identity
        .protect_bytes()
        .map_err(|_| invalid("Could not protect local device identity"))?;
    let pinned_v2 = scan_v2_pins(root)?;
    let mut genesis = RosterEvent {
        workspace_id,
        seq: 0,
        epoch: 0,
        prev_hash: None,
        action: RosterAction::Genesis,
        author_device_id: settings.id.clone(),
        target_device_id: settings.id.clone(),
        target_public_key: Some(hex::encode(identity.public())),
        at: now_unix_nanos()?,
        signature: String::new(),
    };
    genesis.signature = hex::encode(identity.sign(&genesis.signing_bytes()?));
    let events = vec![genesis];
    let roster = verify_roster(Some(workspace_id), &events)?;
    store_io::publish(&identity_file_path(root), &protected)?;
    write_trust_file(
        root,
        workspace_id,
        &settings.id,
        &roster,
        &events,
        &pinned_v2,
        &BTreeMap::new(),
    )?;
    let _ = load_required(root)?;
    Ok(workspace_id)
}

fn verify_invite(invite: &PairingInvite) -> io::Result<VerifiedRoster> {
    let roster = verify_roster(Some(invite.workspace_id), &invite.roster)?;
    let sponsor_key = roster
        .active
        .get(&invite.sponsor_device_id)
        .ok_or_else(|| invalid("Pairing sponsor is not active in workspace roster"))?;
    let declared_key = decode_bytes::<32>(&invite.sponsor_public_key, "sponsor public key")?;
    if *sponsor_key != declared_key {
        return Err(invalid(
            "Pairing invite sponsor key does not match workspace roster",
        ));
    }
    let _ = decode_bytes::<32>(&invite.nonce, "pairing nonce")?;
    let signature = decode_bytes::<64>(&invite.signature, "pairing invite signature")?;
    let payload = invite_signing_bytes(
        invite.workspace_id,
        &invite.sponsor_device_id,
        &invite.sponsor_public_key,
        &invite.nonce,
        &roster.head_hash,
    )?;
    verify(sponsor_key, &payload, &signature)
        .map_err(|_| invalid("Invalid pairing invite signature"))?;
    Ok(roster)
}

/// Creates a signed pairing invitation from an active enrolled device.
pub fn create_pairing_invite(root: &Path) -> io::Result<PairingInvite> {
    let trust = load_required(root)?;
    if !trust.is_local_active() {
        return Err(invalid("Only an active device can create a pairing invite"));
    }
    let sponsor_public_key = hex::encode(trust.identity.public());
    let nonce = hex::encode(random32());
    let payload = invite_signing_bytes(
        trust.workspace_id,
        &trust.local_device_id,
        &sponsor_public_key,
        &nonce,
        &trust.roster.head_hash,
    )?;
    let signature = hex::encode(trust.identity.sign(&payload));
    Ok(PairingInvite {
        workspace_id: trust.workspace_id,
        sponsor_device_id: trust.local_device_id,
        sponsor_public_key,
        nonce,
        roster: trust.events,
        signature,
    })
}

fn load_or_create_pending_identity(root: &Path) -> io::Result<(Identity, Vec<u8>)> {
    let path = pending_identity_path(root);
    if path.try_exists()? {
        let protected = store_io::read_bounded(&path, MAX_IDENTITY_BYTES)?;
        let identity = Identity::from_protected(&protected)
            .map_err(|_| invalid("Pending protected device identity is corrupt"))?;
        return Ok((identity, protected));
    }
    let identity = Identity::generate();
    let protected = identity
        .protect_bytes()
        .map_err(|_| invalid("Could not protect pending local device identity"))?;
    store_io::publish(&path, &protected)?;
    Ok((identity, protected))
}

/// Verifies an incoming pairing invite and produces a signed join request for this device.
pub fn prepare_join_request(root: &Path, invite: &PairingInvite) -> io::Result<JoinRequest> {
    let _lock = trust_lock(root)?;
    if is_enrolled(root)? {
        return Err(invalid(
            "Cannot join another workspace while already enrolled",
        ));
    }
    let _ = verify_invite(invite)?;
    let settings = DeviceSettings::load_in(root)?;
    let (identity, _) = load_or_create_pending_identity(root)?;
    let public_key = hex::encode(identity.public());
    let payload = join_signing_bytes(
        invite.workspace_id,
        &settings.id,
        &public_key,
        &invite.nonce,
    )?;
    Ok(JoinRequest {
        workspace_id: invite.workspace_id,
        device_id: settings.id,
        public_key,
        nonce: invite.nonce.clone(),
        signature: hex::encode(identity.sign(&payload)),
    })
}

/// Verifies a join request on an active device and appends the new member to the roster.
pub fn approve_join_request(
    root: &Path,
    invite: &PairingInvite,
    request: &JoinRequest,
) -> io::Result<PairingGrant> {
    let _lock = trust_lock(root)?;
    let trust = load_required(root)?;
    if !trust.is_local_active() {
        return Err(invalid("Only an active device can approve pairing"));
    }
    let _ = verify_invite(invite)?;
    if invite.workspace_id != trust.workspace_id
        || invite.sponsor_device_id != trust.local_device_id
        || request.workspace_id != trust.workspace_id
        || request.nonce != invite.nonce
        || !device::valid_id(&request.device_id)
    {
        return Err(invalid(
            "Pairing request does not match invite or workspace",
        ));
    }
    let req_key = decode_bytes::<32>(&request.public_key, "joiner public key")?;
    let req_sig = decode_bytes::<64>(&request.signature, "joiner signature")?;
    let req_payload = join_signing_bytes(
        request.workspace_id,
        &request.device_id,
        &request.public_key,
        &request.nonce,
    )?;
    verify(&req_key, &req_payload, &req_sig)
        .map_err(|_| invalid("Invalid pairing join request signature"))?;

    let mut add = RosterEvent {
        workspace_id: trust.workspace_id,
        seq: trust.roster.seq + 1,
        epoch: trust.roster.epoch,
        prev_hash: Some(trust.roster.head_hash.clone()),
        action: RosterAction::Add,
        author_device_id: trust.local_device_id.clone(),
        target_device_id: request.device_id.clone(),
        target_public_key: Some(request.public_key.clone()),
        at: now_unix_nanos()?,
        signature: String::new(),
    };
    add.signature = hex::encode(trust.identity.sign(&add.signing_bytes()?));
    let mut updated = trust.events.clone();
    updated.push(add);
    let roster = verify_roster_advance(&trust.events, &updated)?;
    write_trust_file(
        root,
        trust.workspace_id,
        &trust.local_device_id,
        &roster,
        &updated,
        &trust.pinned_v2,
        &trust.pinned_revoked_v3,
    )?;
    Ok(PairingGrant {
        workspace_id: trust.workspace_id,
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
        return Err(invalid(
            "Cannot accept pairing grant while already enrolled",
        ));
    }
    let _ = verify_invite(invite)?;
    let settings = DeviceSettings::load_in(root)?;
    let pending_path = pending_identity_path(root);
    let protected = store_io::read_bounded(&pending_path, MAX_IDENTITY_BYTES)
        .map_err(|_| invalid("Pending pairing identity is missing"))?;
    let identity = Identity::from_protected(&protected)
        .map_err(|_| invalid("Pending pairing identity is corrupt"))?;
    let local_pub = identity.public();
    if grant.workspace_id != invite.workspace_id
        || grant.nonce != invite.nonce
        || grant.joined_device_id != settings.id
        || decode_bytes::<32>(&grant.joined_public_key, "grant public key")? != local_pub
    {
        return Err(invalid("Pairing grant does not match pending join"));
    }
    let roster = verify_roster_advance(&invite.roster, &grant.roster)?;
    if roster.active.get(&settings.id) != Some(&local_pub) {
        return Err(invalid(
            "Joined device key is not active in granted workspace roster",
        ));
    }
    let pinned_v2 = scan_v2_pins(root)?;
    store_io::publish(&identity_file_path(root), &protected)?;
    write_trust_file(
        root,
        grant.workspace_id,
        &settings.id,
        &roster,
        &grant.roster,
        &pinned_v2,
        &BTreeMap::new(),
    )?;
    let _ = load_required(root)?;
    let _ = fs::remove_file(&pending_path);
    let _ = fs::remove_dir(root.join(PENDING_DIR));
    Ok(grant.workspace_id)
}

/// Revokes an active device after pinning its currently valid v3 history.
pub fn revoke_device(root: &Path, target_device_id: &str) -> io::Result<Vec<RosterEvent>> {
    let _lock = trust_lock(root)?;
    let trust = load_required(root)?;
    if !trust.is_local_active() {
        return Err(invalid("Only an active device can revoke another device"));
    }
    let target_key = trust
        .roster
        .active
        .get(target_device_id)
        .copied()
        .ok_or_else(|| invalid("Target device is not active in workspace roster"))?;
    let mut pinned_revoked_v3 = trust.pinned_revoked_v3.clone();
    let new_pins = super::sync_state::collect_v3_pins_for_device(
        root,
        trust.workspace_id,
        target_device_id,
        &target_key,
    )?;
    pinned_revoked_v3.extend(new_pins);

    let mut revoke = RosterEvent {
        workspace_id: trust.workspace_id,
        seq: trust.roster.seq + 1,
        epoch: trust
            .roster
            .epoch
            .checked_add(1)
            .ok_or_else(|| invalid("Roster epoch overflow"))?,
        prev_hash: Some(trust.roster.head_hash.clone()),
        action: RosterAction::Revoke,
        author_device_id: trust.local_device_id.clone(),
        target_device_id: target_device_id.to_owned(),
        target_public_key: None,
        at: now_unix_nanos()?,
        signature: String::new(),
    };
    revoke.signature = hex::encode(trust.identity.sign(&revoke.signing_bytes()?));
    let mut updated = trust.events.clone();
    updated.push(revoke);
    let roster = verify_roster_advance(&trust.events, &updated)?;
    write_trust_file(
        root,
        trust.workspace_id,
        &trust.local_device_id,
        &roster,
        &updated,
        &trust.pinned_v2,
        &pinned_revoked_v3,
    )?;
    Ok(updated)
}

/// Applies an authenticated roster update, pinning accepted v3 history for newly revoked devices.
pub fn apply_roster_update(root: &Path, incoming: &[RosterEvent]) -> io::Result<VerifiedRoster> {
    let _lock = trust_lock(root)?;
    let trust = load_required(root)?;
    let next = verify_roster_advance(&trust.events, incoming)?;
    let mut pinned_revoked_v3 = trust.pinned_revoked_v3.clone();
    for (device_id, old_key) in &trust.roster.active {
        if next.revoked.contains_key(device_id) {
            let new_pins = super::sync_state::collect_v3_pins_for_device(
                root,
                trust.workspace_id,
                device_id,
                old_key,
            )?;
            pinned_revoked_v3.extend(new_pins);
        }
    }
    write_trust_file(
        root,
        trust.workspace_id,
        &trust.local_device_id,
        &next,
        incoming,
        &trust.pinned_v2,
        &pinned_revoked_v3,
    )?;
    Ok(next)
}
