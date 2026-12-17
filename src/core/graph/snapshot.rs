//! Immutable typed projections of the two graph stores.
use super::records::{
    self, GRAPH_STORE, LINK_STORE, MeetingOrgLink, MeetingPersonLink, MeetingTeamLink, Membership,
    Payload, PersonAlias, PersonCore, PersonEmail, PersonName, PersonNotes, PersonOrg, PersonRole,
    PersonSide, Store, TeamCore, TeamDescription, TeamInstructions, TeamOrg,
};
use meetings_domain::{
    entity::{Meeting as MeetingEntity, Register},
    ids::Id,
};
use std::{collections::BTreeMap, io, path::Path, sync::Arc};

#[derive(Clone, Debug, Default)]
pub struct MeetingLinksSnapshot {
    pub people: BTreeMap<String, Register<MeetingPersonLink>>,
    pub teams: BTreeMap<String, Register<MeetingTeamLink>>,
    pub orgs: BTreeMap<String, Register<MeetingOrgLink>>,
}

#[derive(Clone, Debug, Default)]
pub struct GraphSnapshot {
    pub people: BTreeMap<String, Register<PersonCore>>,
    pub person_names: BTreeMap<String, Register<PersonName>>,
    pub person_roles: BTreeMap<String, Register<PersonRole>>,
    pub person_notes: BTreeMap<String, Register<PersonNotes>>,
    pub person_orgs: BTreeMap<String, Register<PersonOrg>>,
    pub person_sides: BTreeMap<String, Register<PersonSide>>,
    pub person_aliases: BTreeMap<String, Register<PersonAlias>>,
    pub person_emails: BTreeMap<String, Register<PersonEmail>>,
    pub teams: BTreeMap<String, Register<TeamCore>>,
    pub team_orgs: BTreeMap<String, Register<TeamOrg>>,
    pub team_descriptions: BTreeMap<String, Register<TeamDescription>>,
    pub team_instructions: BTreeMap<String, Register<TeamInstructions>>,
    pub memberships: BTreeMap<String, Register<Membership>>,
    pub links: MeetingLinksSnapshot,
    pub problems: Vec<String>,
}

fn problem(problems: &mut Vec<String>, key: &str) {
    problems.push(format!("Could not read graph register {key}"));
}

fn read<T: Payload>(
    store: &Store,
    problems: &mut Vec<String>,
    meeting: bool,
) -> BTreeMap<String, Register<T>> {
    let mut out = BTreeMap::new();
    for (name, value) in store {
        let Some(tail) = name.strip_prefix(T::PREFIX) else {
            continue;
        };
        let ids: Vec<_> = tail.split(':').collect();
        let bad_shape = ids.len() != T::IDS
            || ids.iter().any(|id| id.is_empty())
            || (meeting && ids[0].parse::<Id<MeetingEntity>>().is_err());
        if bad_shape {
            problem(problems, name);
        } else if let Ok(register) = records::decode::<T>(value) {
            out.insert(tail.into(), register);
        } else {
            problem(problems, name);
        }
    }
    out
}

impl GraphSnapshot {
    pub fn load(root: &Path) -> io::Result<Arc<Self>> {
        let (graph, graph_incomplete): (Store, bool) =
            super::super::sync_state::load_report(root, GRAPH_STORE)?;
        let (links, links_incomplete): (Store, bool) =
            super::super::sync_state::load_report(root, LINK_STORE)?;
        let mut problems = Vec::new();
        for (incomplete, store) in [
            (graph_incomplete, GRAPH_STORE),
            (links_incomplete, LINK_STORE),
        ] {
            if incomplete {
                problems.push(format!("Some synced records in {store} could not be read"));
            }
        }
        Ok(Arc::new(Self {
            people: read(&graph, &mut problems, false),
            person_names: read(&graph, &mut problems, false),
            person_roles: read(&graph, &mut problems, false),
            person_notes: read(&graph, &mut problems, false),
            person_orgs: read(&graph, &mut problems, false),
            person_sides: read(&graph, &mut problems, false),
            person_aliases: read(&graph, &mut problems, false),
            person_emails: read(&graph, &mut problems, false),
            teams: read(&graph, &mut problems, false),
            team_orgs: read(&graph, &mut problems, false),
            team_descriptions: read(&graph, &mut problems, false),
            team_instructions: read(&graph, &mut problems, false),
            memberships: read(&graph, &mut problems, false),
            links: MeetingLinksSnapshot {
                people: read(&links, &mut problems, true),
                teams: read(&links, &mut problems, true),
                orgs: read(&links, &mut problems, true),
            },
            problems,
        }))
    }
}
