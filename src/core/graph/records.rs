//! Typed payload records and update helpers for the people graph stores.
use super::super::{Meeting, people::Side, store_io, sync_state};
use meetings_domain::{
    PERSONAL_WORKSPACE_ID,
    entity::{self, Register},
    ids::{Id, meeting_id},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io, marker::PhantomData, path::Path};

pub const GRAPH_STORE: &str = "people/graph.json";
pub const LINK_STORE: &str = "people/meeting-links.json";
pub type Store = BTreeMap<String, Value>;

macro_rules! payload {
    ($name:ident, $prefix:literal, $ids:literal, $hashed:literal, $kind:ident, { $($(#[$meta:meta])* $field:ident: $type:ty),* $(,)? }) => {
        #[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
        pub struct $name {
            $($(#[$meta])* pub $field: $type,)*
            pub updated_at: String,
        }
        impl Payload for $name {
            const PREFIX: &'static str = $prefix;
            const IDS: usize = $ids;
            const HASHED: bool = $hashed;
        }
        impl $kind for $name {}
    };
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Authority {
    #[default]
    User,
    Migration,
    Roster,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MembershipRole {
    Lead,
    #[default]
    Member,
    Stakeholder,
    Guest,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParticipantState {
    #[default]
    Confirmed,
    Dismissed,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GraphOpKind {
    #[default]
    MergePeople,
    SplitPerson,
}

payload!(PersonCore, "person_core:", 1, false, GraphPayload, { is_self: bool, hidden: bool });
payload!(PersonName, "person_name:", 1, false, GraphPayload, { display_name: String, locked: bool });
payload!(PersonRole, "person_role:", 1, false, GraphPayload, { role_title: String });
payload!(PersonNotes, "person_notes:", 1, false, GraphPayload, { notes: String });
payload!(PersonOrg, "person_org:", 1, false, GraphPayload, {
    #[serde(default)] org_id: Option<String>, cleared_manually: bool,
    locked: bool, authority: Authority, revision: String,
});
payload!(PersonSide, "person_side:", 1, false, GraphPayload, {
    #[serde(default)] side: Option<Side>, cleared_manually: bool,
    locked: bool, authority: Authority, revision: String,
});
payload!(PersonAlias, "person_alias:", 2, true, GraphPayload, {
    value: String, normalized: String, source: String, active: bool, locked: bool,
});
payload!(PersonEmail, "person_email:", 2, true, GraphPayload, {
    address_norm: String, source: String, primary: bool, active: bool, locked: bool,
});
payload!(PersonMerge, "person_merge:", 1, false, GraphPayload, {
    into_person_id: String, op_id: String, active: bool,
});
payload!(GraphOp, "graph_op:", 1, false, GraphPayload, {
    kind: GraphOpKind,
    label: String,
    device_id: String,
    from_person_id: String,
    into_person_id: String,
    created_at: String,
    #[serde(default)] expected_post_versions: BTreeMap<String, String>,
    #[serde(default)] depends_on_ops: Vec<String>,
    backup_rel: String,
    backup_blake3: String,
    #[serde(default)] undone_at: Option<String>,
});
payload!(TeamCore, "team_core:", 1, false, GraphPayload, {
    name: String, slug: String,
    #[serde(default)] color_token: Option<String>, archived: bool,
});
payload!(TeamOrg, "team_org:", 1, false, GraphPayload, {
    #[serde(default)] org_id: Option<String>,
});
payload!(TeamDescription, "team_description:", 1, false, GraphPayload, { description: String });
payload!(TeamInstructions, "team_instructions:", 1, false, GraphPayload, { instructions: String });
payload!(Membership, "membership:", 2, false, GraphPayload, {
    role: MembershipRole, source: String, active: bool, locked: bool,
});
payload!(MeetingPersonLink, "mlink_part:", 2, false, LinkPayload, {
    state: ParticipantState, locked: bool,
});
payload!(MeetingTeamLink, "mlink_team:", 2, false, LinkPayload, { active: bool });
payload!(MeetingOrgLink, "mlink_org:", 2, false, LinkPayload, { active: bool });

pub trait Payload: Clone + Default + PartialEq + Serialize + DeserializeOwned {
    const PREFIX: &'static str;
    const IDS: usize;
    const HASHED: bool;
}
pub trait GraphPayload: Payload {}
pub trait LinkPayload: Payload {}

pub struct Key<T> {
    pub(super) name: String,
    marker: PhantomData<fn() -> T>,
}

fn build<T: Payload>(ids: &[&str]) -> io::Result<Key<T>> {
    if ids.len() != T::IDS || ids.iter().any(|id| id.is_empty() || id.contains(':')) {
        return Err(store_io::invalid(
            "Graph register ids must be nonempty and contain no ':'",
        ));
    }
    Ok(Key {
        name: format!("{}{}", T::PREFIX, ids.join(":")),
        marker: PhantomData,
    })
}

pub fn key<T: GraphPayload>(ids: &[&str]) -> io::Result<Key<T>> {
    build(ids)
}

pub fn hashed_key<T: GraphPayload>(person: &str, normalized: &str) -> io::Result<Key<T>> {
    if !T::HASHED {
        return Err(store_io::invalid(
            "This graph register is not keyed by a hash",
        ));
    }
    if normalized.is_empty() {
        return Err(store_io::invalid(
            "Graph register hash input must be nonempty",
        ));
    }
    let digest = blake3::hash(normalized.as_bytes()).to_hex();
    key::<T>(&[person, &digest.as_str()[..16]])
}

pub fn meeting_identity(meeting: &Meeting) -> io::Result<Id<entity::Meeting>> {
    let device = meeting
        .source_device_id
        .as_deref()
        .ok_or_else(|| store_io::invalid("Meeting source device is unknown"))?;
    meeting_id(device, &meeting.id).map_err(|_| store_io::invalid("Meeting identity is invalid"))
}

pub fn link_key<T: LinkPayload>(meeting: &Meeting, id: &str) -> io::Result<Key<T>> {
    let meeting = meeting_identity(meeting)?.to_string();
    build(&[&meeting, id])
}

pub(super) fn decode<T: Payload>(value: &Value) -> io::Result<Register<T>> {
    let register: Register<T> = serde_json::from_value(value.clone())
        .map_err(|_| store_io::invalid("Graph register is unreadable"))?;
    if register.workspace_id != PERSONAL_WORKSPACE_ID {
        return Err(store_io::invalid(
            "Graph register belongs to another workspace",
        ));
    }
    Ok(register)
}

pub(super) fn update_register<T: Payload>(
    root: &Path,
    store: &str,
    key: Key<T>,
    change: impl FnOnce(&mut T),
) -> io::Result<Store> {
    sync_state::update_checked(root, store, |state: &mut Store| {
        let (mut register, existed) = match state.get(&key.name) {
            Some(value) => (decode(value)?, true),
            None => (Register::new(PERSONAL_WORKSPACE_ID, T::default()), false),
        };
        let before = register.data.clone();
        change(&mut register.data);
        if existed && register.data == before {
            return Ok(());
        }
        let mut value = serde_json::to_value(&register)?;
        value
            .as_object_mut()
            .ok_or_else(|| store_io::invalid("Invalid graph register"))?
            .insert(
                "updated_at".into(),
                json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            );
        state.insert(key.name.clone(), value);
        Ok(())
    })
}
