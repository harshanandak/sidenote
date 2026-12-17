//! Immutable typed projections of the two graph stores.
use super::records::{
    self, GRAPH_STORE, LINK_STORE, MeetingOrgLink, MeetingPersonLink, MeetingTeamLink, Membership,
    PersonAlias, PersonCore, PersonEmail, PersonName, PersonNotes, PersonOrg, PersonRole,
    PersonSide, Store, TeamCore, TeamDescription, TeamInstructions, TeamOrg,
};
use meetings_domain::{
    entity::{Meeting as MeetingEntity, Register},
    ids::Id,
};
use std::{collections::BTreeMap, io, path::Path, sync::Arc};

#[derive(Clone, Debug, Default)]
pub struct PersonSnapshot {
    pub core: Option<Register<PersonCore>>,
    pub name: Option<Register<PersonName>>,
    pub role: Option<Register<PersonRole>>,
    pub notes: Option<Register<PersonNotes>>,
    pub org: Option<Register<PersonOrg>>,
    pub side: Option<Register<PersonSide>>,
    pub aliases: BTreeMap<String, Register<PersonAlias>>,
    pub emails: BTreeMap<String, Register<PersonEmail>>,
}

#[derive(Clone, Debug, Default)]
pub struct TeamSnapshot {
    pub core: Option<Register<TeamCore>>,
    pub org: Option<Register<TeamOrg>>,
    pub description: Option<Register<TeamDescription>>,
    pub instructions: Option<Register<TeamInstructions>>,
}

#[derive(Clone, Debug, Default)]
pub struct MeetingLinksSnapshot {
    pub people: BTreeMap<(Id<MeetingEntity>, String), Register<MeetingPersonLink>>,
    pub teams: BTreeMap<(Id<MeetingEntity>, String), Register<MeetingTeamLink>>,
    pub orgs: BTreeMap<(Id<MeetingEntity>, String), Register<MeetingOrgLink>>,
}

#[derive(Clone, Debug, Default)]
pub struct GraphSnapshot {
    pub people: BTreeMap<String, PersonSnapshot>,
    pub teams: BTreeMap<String, TeamSnapshot>,
    pub memberships: BTreeMap<(String, String), Register<Membership>>,
    pub links: MeetingLinksSnapshot,
    pub problems: Vec<String>,
}

impl GraphSnapshot {
    pub fn load(root: &Path) -> io::Result<Arc<Self>> {
        let graph: Store = super::super::sync_state::load(root, GRAPH_STORE)?;
        let links: Store = super::super::sync_state::load(root, LINK_STORE)?;
        let mut snapshot = Self::default();
        snapshot.read_graph(&graph);
        snapshot.read_links(&links);
        snapshot.people.retain(|_, person| person.core.is_some());
        snapshot.teams.retain(|_, team| team.core.is_some());
        Ok(Arc::new(snapshot))
    }

    fn problem(&mut self, key: &str) {
        self.problems
            .push(format!("Could not read graph register {key}"));
    }

    fn person(&mut self, id: &str) -> &mut PersonSnapshot {
        self.people.entry(id.into()).or_default()
    }

    fn team(&mut self, id: &str) -> &mut TeamSnapshot {
        self.teams.entry(id.into()).or_default()
    }

    fn read_graph(&mut self, store: &Store) {
        macro_rules! put {
            ($type:ty, $key:expr, $value:expr, $write:expr) => {
                match records::decode::<$type>($value) {
                    Ok(register) => $write(register),
                    Err(_) => self.problem($key),
                }
            };
        }
        for (key, value) in store {
            let parts: Vec<_> = key.split(':').collect();
            match parts.as_slice() {
                ["person_core", id] => {
                    put!(PersonCore, key, value, |r| self.person(id).core = Some(r))
                }
                ["person_name", id] => {
                    put!(PersonName, key, value, |r| self.person(id).name = Some(r))
                }
                ["person_role", id] => {
                    put!(PersonRole, key, value, |r| self.person(id).role = Some(r))
                }
                ["person_notes", id] => {
                    put!(PersonNotes, key, value, |r| self.person(id).notes = Some(r))
                }
                ["person_org", id] => {
                    put!(PersonOrg, key, value, |r| self.person(id).org = Some(r))
                }
                ["person_side", id] => {
                    put!(PersonSide, key, value, |r| self.person(id).side = Some(r))
                }
                ["person_alias", id, hash] => {
                    put!(PersonAlias, key, value, |r| {
                        self.person(id).aliases.insert((*hash).into(), r);
                    })
                }
                ["person_email", id, hash] => {
                    put!(PersonEmail, key, value, |r| {
                        self.person(id).emails.insert((*hash).into(), r);
                    })
                }
                ["team_core", id] => put!(TeamCore, key, value, |r| self.team(id).core = Some(r)),
                ["team_org", id] => put!(TeamOrg, key, value, |r| self.team(id).org = Some(r)),
                ["team_description", id] => {
                    put!(TeamDescription, key, value, |r| self.team(id).description =
                        Some(r))
                }
                ["team_instructions", id] => {
                    put!(TeamInstructions, key, value, |r| self
                        .team(id)
                        .instructions =
                        Some(r))
                }
                ["membership", team, person] => {
                    put!(Membership, key, value, |r| {
                        self.memberships
                            .insert(((*team).into(), (*person).into()), r);
                    })
                }
                [
                    "person_core" | "person_name" | "person_role" | "person_notes" | "person_org"
                    | "person_side" | "person_alias" | "person_email" | "team_core" | "team_org"
                    | "team_description" | "team_instructions" | "membership",
                    ..,
                ] => self.problem(key),
                _ => {}
            }
        }
    }

    fn read_links(&mut self, store: &Store) {
        macro_rules! put {
            ($type:ty, $key:expr, $meeting:expr, $value:expr, $write:expr) => {
                match ($meeting.parse(), records::decode::<$type>($value)) {
                    (Ok(meeting), Ok(register)) => $write(meeting, register),
                    _ => self.problem($key),
                }
            };
        }
        for (key, value) in store {
            let parts: Vec<_> = key.split(':').collect();
            match parts.as_slice() {
                ["mlink_part", meeting, person] => {
                    put!(MeetingPersonLink, key, meeting, value, |meeting, r| {
                        self.links.people.insert((meeting, (*person).into()), r);
                    })
                }
                ["mlink_team", meeting, team] => {
                    put!(MeetingTeamLink, key, meeting, value, |meeting, r| {
                        self.links.teams.insert((meeting, (*team).into()), r);
                    })
                }
                ["mlink_org", meeting, org] => {
                    put!(MeetingOrgLink, key, meeting, value, |meeting, r| {
                        self.links.orgs.insert((meeting, (*org).into()), r);
                    })
                }
                ["mlink_part" | "mlink_team" | "mlink_org", ..] => self.problem(key),
                _ => {}
            }
        }
    }
}
