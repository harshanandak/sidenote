//! Immutable typed projections of the two graph stores.
use super::records::{
    self, GRAPH_STORE, GraphOp, LINK_STORE, MeetingOrgLink, MeetingPersonLink, MeetingTeamLink,
    Membership, Payload, PersonAlias, PersonCore, PersonEmail, PersonMerge, PersonName,
    PersonNotes, PersonOrg, PersonRole, PersonSide, Store, TeamCore, TeamDescription,
    TeamInstructions, TeamOrg,
};
use meetings_domain::{
    entity::{Meeting as MeetingEntity, Register},
    ids::Id,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::Arc,
};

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
    pub merges: BTreeMap<String, Register<PersonMerge>>,
    pub ops: BTreeMap<String, Register<GraphOp>>,
    pub merge_conflicts: Vec<Vec<String>>,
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
        let mut snap = Self {
            people: read(&graph, &mut problems, false),
            person_names: read(&graph, &mut problems, false),
            person_roles: read(&graph, &mut problems, false),
            person_notes: read(&graph, &mut problems, false),
            person_orgs: read(&graph, &mut problems, false),
            person_sides: read(&graph, &mut problems, false),
            person_aliases: read(&graph, &mut problems, false),
            person_emails: read(&graph, &mut problems, false),
            merges: read(&graph, &mut problems, false),
            ops: read(&graph, &mut problems, false),
            merge_conflicts: Vec::new(),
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
        };
        let cycles: BTreeSet<_> = snap.merges.keys().filter_map(|k| snap.walk(k).1).collect();
        snap.merge_conflicts = cycles.into_iter().collect();
        Ok(Arc::new(snap))
    }

    fn walk(&self, start: &str) -> (String, Option<Vec<String>>) {
        let (mut cur, mut path) = (start.to_string(), Vec::<String>::new());
        while let Some(m) = self.merges.get(&cur).filter(|r| r.data.active) {
            if let Some(pos) = path.iter().position(|id| id == &cur) {
                let mut cyc = path[pos..].to_vec();
                cyc.sort();
                return (cyc[0].clone(), Some(cyc));
            }
            path.push(cur);
            cur = m.data.into_person_id.clone();
        }
        (cur, None)
    }
    pub fn resolve_person_id(&self, id: &str) -> (String, bool) {
        let (canon, cyc) = self.walk(id);
        (canon, cyc.is_some())
    }
    pub fn merged_sources(&self, id: &str) -> BTreeSet<String> {
        let canon = self.walk(id).0;
        let ids = self
            .people
            .keys()
            .chain(self.person_names.keys())
            .chain(self.merges.keys());
        let mut out = BTreeSet::from([canon.clone()]);
        out.extend(ids.filter(|p| self.walk(p).0 == canon).cloned());
        out
    }
    pub fn effective_aliases(&self, id: &str) -> Vec<&PersonAlias> {
        let srcs = self.merged_sources(id);
        self.person_aliases
            .iter()
            .filter_map(|(k, r)| {
                (r.data.active && k.split_once(':').is_some_and(|(p, _)| srcs.contains(p)))
                    .then_some(&r.data)
            })
            .collect()
    }
    pub fn effective_emails(&self, id: &str) -> Vec<&PersonEmail> {
        let srcs = self.merged_sources(id);
        self.person_emails
            .iter()
            .filter_map(|(k, r)| {
                (r.data.active && k.split_once(':').is_some_and(|(p, _)| srcs.contains(p)))
                    .then_some(&r.data)
            })
            .collect()
    }
    pub fn effective_memberships(&self, id: &str) -> Vec<(String, &Membership)> {
        let srcs = self.merged_sources(id);
        self.memberships
            .iter()
            .filter_map(|(k, r)| {
                let (t, p) = k.split_once(':')?;
                (r.data.active && srcs.contains(p)).then(|| (t.into(), &r.data))
            })
            .collect()
    }
}
