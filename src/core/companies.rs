//! Explicit company identities and person links, published together in one journal transaction.
use super::{Meeting, TaskItem, Teams, UiPrefs, orgs, people, store_io, sync_state};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

const STORE: &str = "companies.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Company {
    pub id: String,
    pub name: String,
    pub domain: Option<String>,
    pub notes: Option<String>,
    pub aliases: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonLink {
    /// Older email-only entries are eligible for domain inference.
    pub explicitly_unlinked: bool,
    pub company_id: Option<String>,
    pub email: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Catalog {
    pub records: BTreeMap<String, Company>,
    pub people: BTreeMap<String, PersonLink>,
    pub migrated: bool,
}

fn strict_entry<T: DeserializeOwned>(
    value: serde_json::Value,
    allowed: &[&str],
) -> Result<T, String> {
    let unknown = value
        .as_object()
        .ok_or_else(|| "entry must be an object".to_string())?
        .keys()
        .find(|key| !allowed.contains(&key.as_str()))
        .cloned();
    if let Some(key) = unknown {
        return Err(format!("unknown entry field {key}"));
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

const REMOVED_MARKER: &str = "removed";

fn is_removed_marker(value: &serde_json::Value) -> bool {
    value.as_object().is_some_and(|obj| {
        obj.len() == 1 && obj.get(REMOVED_MARKER) == Some(&serde_json::json!(true))
    })
}

fn serialize_entries<T: Serialize, S>(
    map: &BTreeMap<String, Option<T>>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    use serde::ser::SerializeMap;
    let mut out = serializer.serialize_map(Some(map.len()))?;
    for (key, value) in map {
        match value {
            Some(entry) => out.serialize_entry(key, entry)?,
            None => out.serialize_entry(key, &serde_json::json!({ REMOVED_MARKER: true }))?,
        }
    }
    out.end()
}

fn strict_links<'de, D>(deserializer: D) -> Result<BTreeMap<String, Option<PersonLink>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let entries = BTreeMap::<String, serde_json::Value>::deserialize(deserializer)?;
    entries
        .into_iter()
        .map(|(person, value)| {
            if person.is_empty() {
                return Err(serde::de::Error::custom("empty person key"));
            }
            if is_removed_marker(&value) {
                return Ok((person, None));
            }
            let link =
                strict_entry::<PersonLink>(value, &["explicitly_unlinked", "company_id", "email"])
                    .map_err(serde::de::Error::custom)?;
            Ok((person, Some(link)))
        })
        .collect()
}

fn strict_companies<'de, D>(deserializer: D) -> Result<BTreeMap<String, Option<Company>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let entries = BTreeMap::<String, serde_json::Value>::deserialize(deserializer)?;
    entries
        .into_iter()
        .map(|(id, value)| {
            if id.is_empty() {
                return Err(serde::de::Error::custom("empty company key"));
            }
            if is_removed_marker(&value) {
                return Ok((id, None));
            }
            let company =
                strict_entry::<Company>(value, &["id", "name", "domain", "notes", "aliases"])
                    .map_err(serde::de::Error::custom)?;
            if company.id != id {
                return Err(serde::de::Error::custom("company entry id mismatch"));
            }
            Ok((id, Some(company)))
        })
        .collect()
}
fn strict_merges<'de, D>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let entries = BTreeMap::<String, serde_json::Value>::deserialize(deserializer)?;
    entries
        .into_iter()
        .map(|(from, value)| {
            if from.is_empty() {
                return Err(serde::de::Error::custom("empty merge source id"));
            }
            let into = value
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| serde::de::Error::custom("merge target must be a non-empty id"))?;
            Ok((from, into.to_string()))
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Undo {
    pub label: String,
    pub before: Catalog,
    pub after: Catalog,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Wire {
    catalog: Catalog,
    undo: Option<Undo>,
    #[serde(
        default,
        serialize_with = "serialize_entries",
        deserialize_with = "strict_links"
    )]
    links: BTreeMap<String, Option<PersonLink>>,
    #[serde(
        default,
        serialize_with = "serialize_entries",
        deserialize_with = "strict_companies"
    )]
    companies: BTreeMap<String, Option<Company>>,
    #[serde(default, deserialize_with = "strict_merges")]
    merges: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(from = "Wire", into = "Wire")]
pub struct Companies {
    pub catalog: Catalog,
    pub undo: Option<Undo>,
    links: BTreeMap<String, Option<PersonLink>>,
    companies: BTreeMap<String, Option<Company>>,
    merges: BTreeMap<String, String>,
    base: Catalog,
    pub degraded: bool,
    pub read_seq: u64,
}

impl PartialEq for Companies {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            catalog,
            undo,
            links,
            companies,
            merges,
            base,
            degraded,
            read_seq: _,
        } = self;
        *catalog == other.catalog
            && *undo == other.undo
            && *links == other.links
            && *companies == other.companies
            && *merges == other.merges
            && *base == other.base
            && *degraded == other.degraded
    }
}

impl Eq for Companies {}

impl From<Wire> for Companies {
    fn from(wire: Wire) -> Self {
        let mut data = Self {
            catalog: wire.catalog,
            undo: wire.undo,
            links: wire.links,
            companies: wire.companies,
            merges: wire.merges,
            base: Catalog::default(),
            degraded: false,
            read_seq: 0,
        };
        data.overlay_entries();
        data.resolve_merged_links();
        data.base = data.catalog.clone();
        data
    }
}

impl From<Companies> for Wire {
    fn from(mut data: Companies) -> Self {
        let base = std::mem::take(&mut data.base);
        data.sync_changed_entries(&base);
        Self {
            catalog: data.catalog,
            undo: data.undo,
            links: data.links,
            companies: data.companies,
            merges: data.merges,
        }
    }
}
#[derive(Clone, Debug, Default)]
pub enum LinkIntent {
    #[default]
    Keep,
    Unlink,
    Assign(String),
}

#[derive(Clone, Copy)]
enum CompanyWrite {
    Create,
    Edit,
    Automatic,
}

impl Companies {
    fn overlay_entries(&mut self) {
        for (id, company) in &self.companies {
            match company {
                Some(company) => {
                    self.catalog.records.insert(id.clone(), company.clone());
                }
                None => {
                    self.catalog.records.remove(id);
                }
            }
        }
        for (person, link) in &self.links {
            match link {
                Some(link) => {
                    self.catalog.people.insert(person.clone(), link.clone());
                }
                None => {
                    self.catalog.people.remove(person);
                }
            }
        }
    }
    fn sync_changed_entries(&mut self, before: &Catalog) {
        let people: BTreeSet<_> = before
            .people
            .keys()
            .chain(self.catalog.people.keys())
            .collect();
        for person in people {
            let after = self.catalog.people.get(person);
            if after != before.people.get(person) {
                self.links.insert((*person).clone(), after.cloned());
            }
        }
        let companies: BTreeSet<_> = before
            .records
            .keys()
            .chain(self.catalog.records.keys())
            .collect();
        for id in companies {
            let after = self.catalog.records.get(id);
            if after != before.records.get(id) {
                self.companies.insert((*id).clone(), after.cloned());
            }
        }
    }
    fn follow_merges<'a>(&'a self, start: &'a str) -> Option<&'a str> {
        let mut cur = start;
        let mut seen = BTreeSet::new();
        while seen.insert(cur) {
            let next = self.merges.get(cur)?.as_str();
            if self.catalog.records.contains_key(next) {
                return Some(next);
            }
            cur = next;
        }
        None
    }
    fn resolve_merged_links(&mut self) {
        if self.merges.is_empty() {
            return;
        }
        let updates: Vec<(String, String)> = self
            .catalog
            .people
            .iter()
            .filter_map(|(person, link)| {
                let id = link.company_id.as_deref()?;
                if self.catalog.records.contains_key(id) {
                    return None;
                }
                let resolved = self.follow_merges(id)?;
                Some((person.clone(), resolved.to_string()))
            })
            .collect();
        for (person, resolved) in updates {
            if let Some(link) = self.catalog.people.get_mut(&person) {
                link.company_id = Some(resolved);
            }
        }
    }
    pub fn load(root: &Path) -> io::Result<Self> {
        let read_seq = super::orgs::next_read_seq();
        let (mut data, degraded) = sync_state::load_report::<Self>(root, STORE)?;
        data.degraded = degraded;
        data.read_seq = read_seq;
        Ok(data)
    }
    pub fn find(&self, name: &str) -> Option<&Company> {
        let key = people::key(name);
        self.catalog.records.values().find(|c| {
            people::key(&c.name) == key || c.aliases.iter().any(|a| people::key(a) == key)
        })
    }
    pub fn company_for(&self, name: &str) -> Option<&Company> {
        self.catalog
            .people
            .get(&people::key(name))?
            .company_id
            .as_ref()
            .and_then(|id| self.catalog.records.get(id))
    }
    /// Only explicit, previously saved company text is imported. Meetings are never an input.
    pub fn migrate(root: &Path) -> io::Result<Self> {
        let current = Self::load(root)?;
        if current.degraded || current.catalog.migrated {
            return Ok(current);
        }
        let prefs: serde_json::Value = store_io::read(&root.join("local/ui.json"))?;
        let legacy: serde_json::Value = store_io::read(&root.join("people.json"))?;
        let mut names = BTreeMap::new();
        let mut emails = BTreeMap::new();
        if let Some(map) = prefs
            .get("people_emails")
            .and_then(serde_json::Value::as_object)
        {
            for (person, email) in map {
                if let Some(email) = email.as_str() {
                    emails.insert(people::key(person), email.to_string());
                }
            }
        }
        if let Some(map) = prefs
            .get("people_companies")
            .and_then(serde_json::Value::as_object)
        {
            for (person, company) in map {
                if let Some(company) = company.as_str() {
                    names.insert(people::key(person), company.to_string());
                }
            }
        }
        if let Some(rows) = legacy.get("people").and_then(serde_json::Value::as_array) {
            for row in rows {
                if let (Some(person), Some(company)) = (
                    row.get("name").and_then(serde_json::Value::as_str),
                    row.get("company").and_then(serde_json::Value::as_str),
                ) {
                    names.insert(people::key(person), company.to_string());
                }
                if let (Some(person), Some(email)) = (
                    row.get("name").and_then(serde_json::Value::as_str),
                    row.get("email").and_then(serde_json::Value::as_str),
                ) {
                    emails.insert(people::key(person), email.to_string());
                }
            }
        }
        // Back up original bytes before the first publication. Keep the source files intact.
        for source in ["local/ui.json", "people.json"] {
            let path = root.join(source);
            let backup = root.join("local/company-migration-backup").join(source);
            if path.try_exists()? && !backup.try_exists()? {
                store_io::atomic_write(
                    &backup,
                    &store_io::read_bounded(&path, super::file_reads::SUMMARY_MAX)?,
                )?;
            }
        }
        Self::save(root, |file: &mut Self| {
            if file.catalog.migrated {
                return Ok(());
            }
            for (person, name) in names {
                if people::key(&name).is_empty()
                    || person.is_empty()
                    || file
                        .catalog
                        .people
                        .get(&person)
                        .is_some_and(|link| link.explicitly_unlinked || link.company_id.is_some())
                {
                    continue;
                }
                let id = match file.find(&name) {
                    Some(c) => c.id.clone(),
                    None => {
                        let id = sync_state::new_id(root)?;
                        file.catalog.records.insert(
                            id.clone(),
                            Company {
                                id: id.clone(),
                                name: name.split_whitespace().collect::<Vec<_>>().join(" "),
                                ..Default::default()
                            },
                        );
                        id
                    }
                };
                file.catalog
                    .people
                    .entry(person)
                    .or_default()
                    .company_id
                    .get_or_insert(id);
            }
            for (person, email) in emails {
                if !person.is_empty() && !email.trim().is_empty() {
                    file.catalog
                        .people
                        .entry(person)
                        .or_default()
                        .email
                        .get_or_insert(email);
                }
            }
            file.catalog.migrated = true;
            Ok(())
        })
    }
    pub fn create_company(root: &Path, company: Company) -> io::Result<Self> {
        Self::write_company(root, company, CompanyWrite::Create)
    }
    pub fn edit_company(root: &Path, company: Company) -> io::Result<Self> {
        if company.id.is_empty() {
            return Err(store_io::invalid("Choose an existing company."));
        }
        Self::write_company(root, company, CompanyWrite::Edit)
    }
    pub fn save_company(root: &Path, company: Company) -> io::Result<Self> {
        if company.id.is_empty() {
            Self::create_company(root, company)
        } else {
            Self::write_company(root, company, CompanyWrite::Automatic)
        }
    }
    fn write_company(root: &Path, mut company: Company, mode: CompanyWrite) -> io::Result<Self> {
        company.name = company
            .name
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if company.name.is_empty() {
            return Err(store_io::invalid("Enter a company name."));
        }
        if company.id.is_empty() {
            company.id = sync_state::new_id(root)?;
        }
        Self::change(root, "Edit company", move |file| {
            let create = match mode {
                CompanyWrite::Create => true,
                CompanyWrite::Edit => false,
                CompanyWrite::Automatic => {
                    !file.catalog.records.contains_key(&company.id)
                        && !file.companies.contains_key(&company.id)
                        && !file.merges.contains_key(&company.id)
                }
            };
            if create {
                if file.catalog.records.contains_key(&company.id)
                    || file.companies.contains_key(&company.id)
                    || file.merges.contains_key(&company.id)
                {
                    return Err(store_io::invalid("That company already exists."));
                }
            } else if !file.catalog.records.contains_key(&company.id) {
                let resolved = file.follow_merges(&company.id).map(str::to_owned);
                let Some(resolved) = resolved else {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        store_io::UserMessage(orgs::REMOVED_COMPANY_MESSAGE.into()),
                    ));
                };
                company.id = resolved;
            }
            if file.catalog.records.values().any(|c| {
                c.id != company.id
                    && std::iter::once(&company.name)
                        .chain(&company.aliases)
                        .any(|name| {
                            people::key(&c.name) == people::key(name)
                                || c.aliases
                                    .iter()
                                    .any(|a| people::key(a) == people::key(name))
                        })
            }) {
                return Err(store_io::invalid(
                    "That name or alias belongs to another company. Merge them instead.",
                ));
            }
            if let Some(old) = file.catalog.records.get(&company.id)
                && people::key(&old.name) != people::key(&company.name)
            {
                company.aliases.push(old.name.clone());
            }
            let mut seen = BTreeSet::from([people::key(&company.name)]);
            company
                .aliases
                .retain(|a| !people::key(a).is_empty() && seen.insert(people::key(a)));
            company.domain = company.domain.filter(|s| !s.trim().is_empty());
            company.notes = company.notes.filter(|s| !s.trim().is_empty());
            file.catalog.records.insert(company.id.clone(), company);
            Ok(())
        })
    }
    pub fn link(
        root: &Path,
        person: &str,
        intent: LinkIntent,
        email: Option<String>,
    ) -> io::Result<Self> {
        let person = people::key(person);
        let known_org = if let LinkIntent::Assign(id) = &intent {
            let orgs = super::TaskStore::new(root.to_path_buf()).orgs_snapshot()?;
            orgs.orgs.contains_key(&orgs.resolve_org_id(id).0)
        } else {
            false
        };
        Self::change(root, "Edit person company", move |file| {
            if person.is_empty()
                || matches!(&intent, LinkIntent::Assign(id) if !known_org && !file.catalog.records.contains_key(id))
            {
                return Err(store_io::invalid("Choose an existing person and company."));
            }
            let link = file.catalog.people.entry(person).or_default();
            match intent {
                LinkIntent::Keep => {}
                LinkIntent::Unlink => {
                    link.company_id = None;
                    link.explicitly_unlinked = true;
                }
                LinkIntent::Assign(id) => {
                    link.company_id = Some(id);
                    link.explicitly_unlinked = false;
                }
            }
            link.email = email.filter(|s| !s.trim().is_empty());
            Ok(())
        })
    }
    pub fn merge(root: &Path, from: &str, into: &str) -> io::Result<Self> {
        Self::change(root, "Merge companies", |file| {
            if from == into
                || !file.catalog.records.contains_key(from)
                || !file.catalog.records.contains_key(into)
            {
                return Err(store_io::invalid("Choose two different companies."));
            }
            let source = file.catalog.records.remove(from).unwrap();
            let target = file.catalog.records.get_mut(into).unwrap();
            target.aliases.push(source.name);
            target.aliases.extend(source.aliases);
            if let Some(domain) = source.domain {
                if target.domain.is_none() {
                    target.domain = Some(domain);
                } else if target.domain.as_ref() != Some(&domain) {
                    target.notes = Some(
                        format!(
                            "{}\nMerged domain: {}",
                            target.notes.as_deref().unwrap_or_default(),
                            domain
                        )
                        .trim()
                        .into(),
                    );
                }
            }
            if let Some(notes) = source.notes {
                target.notes = Some(
                    format!("{}\n{}", target.notes.as_deref().unwrap_or_default(), notes)
                        .trim()
                        .into(),
                );
            }
            let mut seen = BTreeSet::from([people::key(&target.name)]);
            target.aliases.retain(|a| seen.insert(people::key(a)));
            for person in file.catalog.people.values_mut() {
                if person.company_id.as_deref() == Some(from) {
                    person.company_id = Some(into.into());
                }
            }
            file.merges.insert(from.to_string(), into.to_string());
            Ok(())
        })
    }
    /// Refuses to save over a partial read, so a result is always the complete catalog.
    fn save(root: &Path, change: impl FnOnce(&mut Self) -> io::Result<()>) -> io::Result<Self> {
        sync_state::update_checked_complete(
            root,
            STORE,
            |file: &mut Self| {
                if Self::load(root)?.degraded {
                    return Err(store_io::invalid(
                        "Unreadable synced state; repair journals first",
                    ));
                }
                change(file)
            },
            |_| Ok(()),
        )
        .map(|saved| {
            let mut saved = Self::from(Wire::from(saved));
            saved.read_seq = super::orgs::next_read_seq();
            saved
        })
    }
    fn change(
        root: &Path,
        label: &str,
        change: impl FnOnce(&mut Self) -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::save(root, |file: &mut Self| {
            let before = file.catalog.clone();
            change(file)?;
            if file.catalog != before {
                file.undo = Some(Undo {
                    label: label.into(),
                    before,
                    after: file.catalog.clone(),
                });
            }
            Ok(())
        })
    }
    pub fn undo(root: &Path) -> io::Result<Self> {
        Self::save(root, |file: &mut Self| {
            let undo = file
                .undo
                .as_ref()
                .ok_or_else(|| store_io::invalid("Nothing to undo."))?;
            if file.catalog != undo.after {
                return Err(store_io::invalid(
                    "Company data changed after this edit. Undo would overwrite newer changes.",
                ));
            }
            file.catalog = undo.before.clone();
            file.undo = None;
            Ok(())
        })
    }
}

pub struct CompanyData<'a> {
    pub people: Vec<people::Person>,
    pub meetings: Vec<&'a Meeting>,
    pub open: Vec<&'a TaskItem>,
    pub ours: Vec<&'a TaskItem>,
    pub decisions: Vec<(&'a Meeting, &'a super::Point)>,
}
pub struct DecisionGroup<'a> {
    pub key: String,
    pub text: &'a str,
    pub citations: Vec<&'a Meeting>,
}

/// Keep the query's newest-first order and one citation per source meeting.
pub fn group_decisions<'a>(
    decisions: &[(&'a Meeting, &'a super::Point)],
) -> Vec<DecisionGroup<'a>> {
    let mut groups: Vec<DecisionGroup<'a>> = Vec::new();
    let mut positions = BTreeMap::new();
    for (meeting, point) in decisions {
        let key = people::key(point.text.trim().trim_end_matches('.').trim());
        if key.is_empty() {
            continue;
        }
        let index = *positions.entry(key.clone()).or_insert_with(|| {
            groups.push(DecisionGroup {
                key,
                text: &point.text,
                citations: Vec::new(),
            });
            groups.len() - 1
        });
        let citations = &mut groups[index].citations;
        if !citations
            .iter()
            .any(|m| m.id == meeting.id && m.device == meeting.device)
        {
            citations.push(meeting);
        }
    }
    groups
}
impl CompanyData<'_> {
    pub fn ask_context(
        &self,
        tasks: &[TaskItem],
        pipeline: &super::Pipeline,
        projects: &super::Projects,
    ) -> super::ask_all::AllContext {
        let meetings: Vec<_> = self.meetings.iter().map(|m| (*m).clone()).collect();
        let tasks: Vec<_> = tasks
            .iter()
            .filter(|t| meetings.iter().any(|m| m.id == t.meeting_id))
            .cloned()
            .collect();
        super::ask_all::all_context(
            &meetings,
            &tasks,
            pipeline,
            projects,
            chrono::Local::now().date_naive(),
            super::ask_all::CONTEXT_CAP,
        )
    }
}
fn resolved_company_for<'a>(
    companies: &'a Companies,
    affiliations: &people::Affiliations,
    teams: &Teams,
    name: &str,
) -> Option<&'a Company> {
    let id = affiliations
        .resolve_by_name(name, teams, |k| {
            let link = companies.catalog.people.get(k)?;
            (link.explicitly_unlinked || link.company_id.is_some()).then(|| {
                link.company_id
                    .as_deref()
                    .filter(|_| !link.explicitly_unlinked)
            })
        })
        .flatten()?;
    companies.catalog.records.get(id)
}

pub fn query<'a>(
    id: &str,
    companies: &Companies,
    meetings: &'a [Meeting],
    teams: &Teams,
    tasks: &'a [TaskItem],
    prefs: &UiPrefs,
    affiliations: &people::Affiliations,
) -> CompanyData<'a> {
    let roster =
        people::roster_with_domains(meetings, teams, tasks, prefs, affiliations, &[], |_| {
            Vec::new()
        });
    query_with_roster(id, companies, meetings, teams, tasks, affiliations, roster)
}

pub fn query_with_roster<'a>(
    id: &str,
    companies: &Companies,
    meetings: &'a [Meeting],
    teams: &Teams,
    tasks: &'a [TaskItem],
    affiliations: &people::Affiliations,
    roster: Vec<people::Person>,
) -> CompanyData<'a> {
    let people: Vec<_> = roster
        .iter()
        .filter(|p| {
            resolved_company_for(companies, affiliations, teams, &p.name)
                .is_some_and(|c| c.id == id)
        })
        .map(|p| people::key(&p.name))
        .collect();
    let mut found: Vec<_> = meetings
        .iter()
        .filter(|m| {
            m.summary
                .people
                .iter()
                .any(|n| people.contains(&people::key(&affiliations.owner_name(n, teams))))
        })
        .collect();
    found.sort_by_key(|m| std::cmp::Reverse(m.started));
    let open = tasks
        .iter()
        .filter(|t| {
            !t.done
                && t.owner.as_ref().is_some_and(|n| {
                    people.contains(&people::key(&affiliations.owner_name(n, teams)))
                })
        })
        .collect();
    let ours = tasks
        .iter()
        .filter(|t| {
            !t.done
                && found.iter().any(|m| m.id == t.meeting_id)
                && t.owner.as_ref().is_some_and(|n| {
                    roster.iter().any(|p| {
                        p.side == Some(people::Side::OurTeam)
                            && people::key(&p.name)
                                == people::key(&affiliations.owner_name(n, teams))
                    })
                })
        })
        .collect();
    let decisions = found
        .iter()
        .flat_map(|m| m.points().filter(|p| p.kind == "decided").map(|p| (*m, p)))
        .collect();
    CompanyData {
        people: roster
            .into_iter()
            .filter(|p| people.contains(&people::key(&p.name)))
            .collect(),
        meetings: found,
        open,
        ours,
        decisions,
    }
}

#[cfg(test)]
#[path = "companies_tests.rs"]
mod tests;
