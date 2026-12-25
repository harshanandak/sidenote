//! Display-time roster from meeting names, owner identity and explicit team evidence.
use super::{Config, Meeting, TaskItem, Teams, UiPrefs, speakers::is_number_label};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    OurTeam,
    External,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RosterRow {
    people: BTreeMap<String, String>,
    aliases: BTreeSet<String>,
    names: BTreeSet<String>,
    automatic: BTreeSet<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum KbOwner {
    Unique(String),
    Ambiguous,
}

#[derive(Clone, Debug, Default)]
pub struct Affiliations {
    pub your_name: String,
    pub company: Option<String>,
    members: Vec<RosterRow>,
    kb_owners: BTreeMap<String, KbOwner>,
    kb_aliases: BTreeMap<String, Vec<(usize, String)>>,
    pub notice: Option<String>,
}
impl PartialEq for Affiliations {
    fn eq(&self, other: &Self) -> bool {
        self.your_name == other.your_name
            && self.company == other.company
            && self.members == other.members
            && self.notice == other.notice
    }
}
impl Eq for Affiliations {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RosterKey {
    repo: std::path::PathBuf,
    commit: String,
    path: String,
}
#[derive(Default)]
struct RosterCache {
    reads: usize,
    entry: Option<(RosterKey, CachedRoster)>,
}
enum CachedRoster {
    Fixed(Option<Vec<RosterRow>>),
    Failed(Instant),
}
enum RosterRead {
    Rows(Vec<RosterRow>),
    NoTable,
    Failed,
}
const ROSTER_RETRY: Duration = Duration::from_secs(60);
impl RosterCache {
    fn read(
        &mut self,
        key: RosterKey,
        now: Instant,
        read: impl FnOnce() -> RosterRead,
    ) -> Option<Vec<RosterRow>> {
        if let Some((cached, entry)) = &self.entry
            && *cached == key
        {
            match entry {
                CachedRoster::Fixed(rows) => return rows.clone(),
                CachedRoster::Failed(retry_at) if now < *retry_at => return None,
                CachedRoster::Failed(_) => {}
            }
        }
        self.reads += 1;
        let (entry, rows) = match read() {
            RosterRead::Rows(rows) => {
                let cached = rows.clone();
                (CachedRoster::Fixed(Some(cached)), Some(rows))
            }
            RosterRead::NoTable => (CachedRoster::Fixed(None), None),
            RosterRead::Failed => (CachedRoster::Failed(now + ROSTER_RETRY), None),
        };
        self.entry = Some((key, entry));
        rows
    }
}
static ROSTER_CACHE: std::sync::Mutex<RosterCache> = std::sync::Mutex::new(RosterCache {
    reads: 0,
    entry: None,
});

impl RosterKey {
    fn resolve(kb: &super::config::KnowledgeBase) -> std::io::Result<Self> {
        use std::{fs, path::PathBuf};
        let source = kb.people_roster_source.trim();
        if kb.repo_path.trim().is_empty() {
            return Err(super::store_io::invalid("Enter the repository folder."));
        }
        if kb.repo_path.chars().any(char::is_control) {
            return Err(super::store_io::invalid(
                "Repository folder cannot contain control characters.",
            ));
        }
        if !kb.revision.starts_with("origin/")
            || kb.revision.len() == 7
            || kb
                .revision
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(super::store_io::invalid(
                "Revision must start with origin/ and contain no whitespace.",
            ));
        }
        if source.is_empty() || !super::daily_check::safe_kb_path(source) {
            return Err(super::store_io::invalid("Invalid roster path."));
        }
        let repo = PathBuf::from(&kb.repo_path);
        let dot_git = repo.join(".git");
        let git = if dot_git.is_file() {
            let text = fs::read_to_string(&dot_git)?;
            repo.join(
                text.trim()
                    .strip_prefix("gitdir: ")
                    .ok_or_else(|| super::store_io::invalid("Invalid Git directory"))?,
            )
        } else {
            dot_git
        };
        let common = match fs::read_to_string(git.join("commondir")) {
            Ok(path) => git.join(path.trim()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => git.clone(),
            Err(error) => return Err(error),
        };
        let mut reference = format!("refs/remotes/{}", kb.revision);
        for _ in 0..8 {
            let loose = fs::read_to_string(git.join(&reference))
                .or_else(|_| fs::read_to_string(common.join(&reference)));
            let commit = match loose {
                Ok(value) => {
                    if let Some(target) = value.trim().strip_prefix("ref: ") {
                        if !target.starts_with("refs/") || target.split('/').any(|p| p == "..") {
                            break;
                        }
                        reference = target.to_owned();
                        continue;
                    }
                    value.trim().to_owned()
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    fs::read_to_string(common.join("packed-refs"))?
                        .lines()
                        .filter_map(|line| line.split_once(' '))
                        .find_map(|(sha, name)| (name == reference).then(|| sha.to_owned()))
                        .ok_or_else(|| super::store_io::invalid("Missing roster revision"))?
                }
                Err(error) => return Err(error),
            };
            if matches!(commit.len(), 40 | 64) && commit.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Ok(Self {
                    repo,
                    commit,
                    path: source.to_owned(),
                });
            }
            break;
        }
        Err(super::store_io::invalid("Invalid roster revision"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedName<T> {
    Unset,
    Conflict,
    Value(T),
}

impl Affiliations {
    /// Diagnostic counter used to measure cold versus warm background roster reads.
    pub fn cache_reads() -> usize {
        ROSTER_CACHE.lock().unwrap_or_else(|e| e.into_inner()).reads
    }

    /// Startup identity is config-only: no roster filesystem access or subprocesses.
    pub fn identity(config: &Config) -> Self {
        Self {
            your_name: config
                .notes
                .as_ref()
                .map(|n| n.your_name.clone())
                .unwrap_or_default(),
            company: (!config.knowledge_base.company_name.trim().is_empty())
                .then(|| config.knowledge_base.company_name.trim().to_owned()),
            ..Default::default()
        }
    }

    /// Background-only refresh. A warm call reads local refs, never starts Git. With Memory off
    /// the roster is not applied: its only setting and diagnostic live in the Memory-gated
    /// Knowledge base card.
    pub fn load(config: &Config) -> Self {
        let mut result = Self::identity(config);
        let kb = &config.knowledge_base;
        let source = kb.people_roster_source.trim();
        if !config.features.memory
            || kb.repo_path.trim().is_empty()
            || source.is_empty()
            || !source.ends_with(".md")
        {
            return result;
        }
        let rows = RosterKey::resolve(kb).ok().and_then(|cache_key| {
            let mut cache = ROSTER_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            cache.read(
                cache_key.clone(),
                Instant::now(),
                || match super::daily_check::git(
                    &kb.repo_path,
                    &["show", &format!("{}:{}", cache_key.commit, cache_key.path)],
                ) {
                    Ok(bytes) => std::str::from_utf8(&bytes)
                        .ok()
                        .and_then(Self::parse_members)
                        .map_or(RosterRead::NoTable, RosterRead::Rows),
                    Err(_) => RosterRead::Failed,
                },
            )
        });
        match rows {
            Some(rows) => result.set_members(rows),
            None => result.notice = Some("Could not read the configured Markdown team roster. Check the repository, revision and Person / Role table.".into()),
        }
        result
    }

    pub fn with_roster(config: &Config, text: &str) -> Self {
        let mut result = Self::identity(config);
        result.set_members(Self::parse_members(text).unwrap_or_default());
        result
    }

    fn set_members(&mut self, members: Vec<RosterRow>) {
        use std::collections::btree_map::Entry;
        let mut kb_owners = BTreeMap::<String, KbOwner>::new();
        let mut kb_aliases = BTreeMap::<String, Vec<(usize, String)>>::new();
        let record_owner =
            |owners: &mut BTreeMap<String, KbOwner>,
             lookup_key: String,
             member: &str,
             member_key: &str| match owners.entry(lookup_key) {
                Entry::Vacant(slot) => {
                    slot.insert(KbOwner::Unique(member.to_owned()));
                }
                Entry::Occupied(mut slot) => {
                    if let KbOwner::Unique(first) = slot.get()
                        && key(first) != member_key
                    {
                        slot.insert(KbOwner::Ambiguous);
                    }
                }
            };
        let mut order = 0usize;
        for row in &members {
            let single = row.people.len() == 1;
            for member in row.people.values() {
                let member_key = key(member);
                record_owner(&mut kb_owners, member_key.clone(), member, &member_key);
                if single {
                    let aliases = kb_aliases.entry(member_key.clone()).or_default();
                    for alias in &row.aliases {
                        let alias_key = key(alias);
                        if alias_key != member_key {
                            record_owner(&mut kb_owners, alias_key, member, &member_key);
                            aliases.push((order, alias.clone()));
                            order += 1;
                        }
                    }
                }
            }
            if !single {
                for alias in &row.aliases {
                    let alias_key = key(alias);
                    if !row.people.contains_key(&alias_key) {
                        kb_owners.insert(alias_key, KbOwner::Ambiguous);
                    }
                }
            }
        }
        self.kb_owners = kb_owners;
        self.kb_aliases = kb_aliases;
        self.members = members;
    }

    fn kb_owner(&self, owner: &str) -> Option<&str> {
        match self.kb_owners.get(&key(owner))? {
            KbOwner::Unique(member) => Some(member.as_str()),
            KbOwner::Ambiguous => None,
        }
    }

    fn local_names_for(&self, id: &str, teams: &Teams) -> Vec<String> {
        let mut seen = BTreeSet::from([id.to_owned()]);
        let mut names = vec![id.to_owned()];
        for alias in teams.teams.iter().flat_map(|t| t.aliases.keys()) {
            let alias_key = key(alias);
            if key(&self.owner_name(alias, teams)) == id && seen.insert(alias_key.clone()) {
                names.push(alias_key);
            }
        }
        names
    }

    /// The person `name` stands for. A number label stands for nobody, even as an alias.
    pub fn owner_name(&self, name: &str, teams: &Teams) -> String {
        if is_number_label(name) {
            return name.to_owned();
        }
        teams.owner_name_with_fallback(name, |owner| self.kb_owner(owner))
    }

    /// Stable hash of the knowledge-base name map, including unique vs ambiguous entries.
    pub fn owner_map_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.kb_owners.len().hash(&mut hasher);
        for (alias, owner) in &self.kb_owners {
            alias.hash(&mut hasher);
            match owner {
                KbOwner::Unique(member) => {
                    0u8.hash(&mut hasher);
                    member.hash(&mut hasher);
                }
                KbOwner::Ambiguous => 1u8.hash(&mut hasher),
            }
        }
        hasher.finish()
    }

    /// Returns unambiguous aliases (local Teams before knowledge base) for `name`.
    pub fn aliases_for(&self, name: &str, teams: &Teams) -> Vec<String> {
        let id = key(name);
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        let mut kb_candidates: Vec<(usize, &String)> = self
            .local_names_for(&id, teams)
            .into_iter()
            .flat_map(|member| {
                self.kb_aliases
                    .get(&member)
                    .into_iter()
                    .flat_map(|aliases| aliases.iter().map(|(order, alias)| (*order, alias)))
            })
            .collect();
        if kb_candidates.len() > 1 {
            kb_candidates.sort_by_key(|(order, _)| *order);
        }
        for alias in teams
            .teams
            .iter()
            .flat_map(|t| t.aliases.keys())
            .chain(kb_candidates.into_iter().map(|(_, alias)| alias))
        {
            let alias_key = key(alias);
            if alias_key != id
                && seen.insert(alias_key)
                && key(&self.owner_name(alias, teams)) == id
            {
                out.push(alias.clone());
            }
        }
        out
    }

    /// Resolves a name-keyed value, distinguishing unset aliases from conflicting ones.
    pub fn resolve_by_name_state<T: PartialEq>(
        &self,
        name: &str,
        teams: &Teams,
        mut lookup: impl FnMut(&str) -> Option<T>,
    ) -> ResolvedName<T> {
        let canonical = self.owner_name(name, teams);
        if let Some(value) = lookup(&key(&canonical)) {
            return ResolvedName::Value(value);
        }
        let mut found: Option<T> = None;
        for alias in self.aliases_for(&canonical, teams) {
            let Some(value) = lookup(&key(&alias)) else {
                continue;
            };
            if found.as_ref().is_some_and(|first| *first != value) {
                return ResolvedName::Conflict;
            }
            found = Some(value);
        }
        found.map_or(ResolvedName::Unset, ResolvedName::Value)
    }

    /// Resolves a name-keyed value: canonical wins; otherwise use alias values if they agree.
    pub fn resolve_by_name<T: PartialEq>(
        &self,
        name: &str,
        teams: &Teams,
        lookup: impl FnMut(&str) -> Option<T>,
    ) -> Option<T> {
        match self.resolve_by_name_state(name, teams, lookup) {
            ResolvedName::Value(value) => Some(value),
            ResolvedName::Unset | ResolvedName::Conflict => None,
        }
    }

    fn parse_members(text: &str) -> Option<Vec<RosterRow>> {
        let mut rows = Vec::new();
        let mut columns = None;
        for line in text.lines() {
            let line = line.trim();
            if !line.starts_with('|') || !line.ends_with('|') {
                if columns.is_some() {
                    break;
                }
                continue;
            }
            let cells: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
            if columns.is_none() {
                // Match the roster schema, never a generic contacts Name table.
                let person = cells.iter().position(|cell| key(cell) == "person");
                let role = cells.iter().any(|cell| key(cell).starts_with("role"));
                if let Some(person) = person.filter(|_| role) {
                    columns = Some((person, cells.iter().position(|cell| key(cell) == "aliases")));
                }
                continue;
            }
            let (person, aliases) = columns?;
            let Some(cell) = cells.get(person) else {
                continue;
            };
            if cell.chars().all(|c| matches!(c, '-' | ':' | ' ')) {
                continue;
            }
            let mut row = RosterRow::default();
            for (index, cell) in std::iter::once((person, *cell))
                .chain(aliases.and_then(|i| cells.get(i).map(|v| (i, *v))))
            {
                let clean = strip_brackets(cell);
                for value in clean.split(['/', ',']) {
                    let display = value
                        .trim()
                        .trim_matches(['*', '`'])
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    let name = key(&display);
                    if named(&name) {
                        if index == person {
                            row.people.entry(name.clone()).or_insert(display);
                        } else {
                            row.aliases.insert(name.clone());
                        }
                        if index != person || name.split_whitespace().count() > 1 {
                            row.automatic.insert(name.clone());
                        }
                        row.names.insert(name);
                    }
                }
            }
            if row
                .names
                .iter()
                .any(|name| name.split_whitespace().count() > 1)
            {
                row.automatic.extend(row.names.iter().cloned());
            }
            if !row.names.is_empty() {
                rows.push(row);
            }
        }
        (!rows.is_empty()).then_some(rows)
    }

    pub fn is_self(&self, name: &str, teams: &Teams) -> bool {
        let name = key(&self.owner_name(name, teams));
        let owner = key(&self.owner_name(&self.your_name, teams));
        if matches!(name.as_str(), "you" | "me") || (!owner.is_empty() && name == owner) {
            return true;
        }
        let Some(first) = owner.split_whitespace().next() else {
            return false;
        };
        if name != first {
            return false;
        }
        let matches: Vec<_> = self
            .members
            .iter()
            .filter(|row| row.names.contains(&name))
            .collect();
        matches.len() == 1
            && !self
                .members
                .iter()
                .filter(|row| *row != matches[0])
                .any(|row| {
                    row.names
                        .iter()
                        .any(|other| other.split_whitespace().next() == Some(first))
                })
    }

    pub fn manual_side(&self, name: &str, teams: &Teams, prefs: &UiPrefs) -> Option<Side> {
        self.resolve_by_name(name, teams, |k| prefs.people_sides.get(k).copied())
    }

    /// Evidence behind a side suggestion: conflicting saved answers, or a roster
    /// name listed only by first name. Aliases are stored normalized; names in the
    /// Person column keep their roster spelling.
    pub fn suggestion_evidence(
        &self,
        name: &str,
        teams: &Teams,
        prefs: &UiPrefs,
    ) -> Option<SuggestionEvidence> {
        self.suggestion_evidence_with_domain(name, teams, prefs, false)
    }

    pub fn suggestion_evidence_with_domain(
        &self,
        name: &str,
        teams: &Teams,
        prefs: &UiPrefs,
        domain_matches_team: bool,
    ) -> Option<SuggestionEvidence> {
        let domain_match = if domain_matches_team {
            DomainMatch::Team
        } else {
            DomainMatch::None
        };
        self.suggestion_evidence_with_domain_match(name, teams, prefs, domain_match)
    }

    pub fn suggestion_evidence_with_domain_match(
        &self,
        name: &str,
        teams: &Teams,
        prefs: &UiPrefs,
        domain_match: DomainMatch,
    ) -> Option<SuggestionEvidence> {
        let state = self.resolve_by_name_state(name, teams, |k| prefs.people_sides.get(k).copied());
        if state == ResolvedName::Conflict {
            return Some(SuggestionEvidence::ConflictingSides);
        }
        let domain_matches_team = domain_match == DomainMatch::Team;
        if self
            .side_with_domain(name, teams, prefs, domain_matches_team)
            .is_some()
        {
            return None;
        }
        if state == ResolvedName::Unset && domain_match == DomainMatch::Mixed {
            return Some(SuggestionEvidence::MixedDomains);
        }
        let name_key = key(name);
        let owner_key = key(&self.owner_name(name, teams));
        let sources = self.local_names_for(&owner_key, teams);
        self.members.iter().find_map(|row| {
            for candidate in [&name_key, &owner_key] {
                if let Some(display) = row.people.get(candidate) {
                    return Some(SuggestionEvidence::RosterName(display.clone()));
                }
            }
            sources
                .iter()
                .find_map(|person| row.people.get(person))
                .map(|display| SuggestionEvidence::RosterName(display.clone()))
        })
    }

    pub fn suggested(&self, name: &str, teams: &Teams, prefs: &UiPrefs) -> bool {
        self.suggestion_evidence(name, teams, prefs).is_some()
    }

    pub fn company_for(&self, name: &str, teams: &Teams) -> Option<&str> {
        (self.is_self(name, teams) || self.automatic(name, teams))
            .then_some(self.company.as_deref())
            .flatten()
    }

    fn automatic(&self, name: &str, teams: &Teams) -> bool {
        let name_key = key(name);
        let owner_key = key(&self.owner_name(name, teams));
        let sources = self.local_names_for(&owner_key, teams);
        self.members.iter().any(|row| {
            row.automatic.contains(&name_key)
                || row.automatic.contains(&owner_key)
                || sources
                    .iter()
                    .any(|person| row.automatic.contains(person) && row.people.contains_key(person))
        })
    }

    /// Returns true if `name` matches any configured Markdown roster member or alias.
    pub fn has_roster_name(&self, name: &str) -> bool {
        let k = key(name);
        self.members.iter().any(|row| row.names.contains(&k))
    }

    pub fn side(&self, name: &str, teams: &Teams, prefs: &UiPrefs) -> Option<Side> {
        self.side_with_domain(name, teams, prefs, false)
    }

    pub fn side_with_domain(
        &self,
        name: &str,
        teams: &Teams,
        prefs: &UiPrefs,
        domain_matches_team: bool,
    ) -> Option<Side> {
        let state = self.resolve_by_name_state(name, teams, |k| prefs.people_sides.get(k).copied());
        if let ResolvedName::Value(side) = state {
            return Some(side);
        }
        (self.is_self(name, teams)
            || self.automatic(name, teams)
            || teams.resolve_team(Some(name), None).is_some()
            || (domain_matches_team && state == ResolvedName::Unset))
            .then_some(Side::OurTeam)
    }
}

/// Validates and normalizes a team email domain, refusing invalid strings and freemail domains.
pub fn normalize_team_domain(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a domain like example.com.".to_owned());
    }
    let domain = super::orgs::normalize_domain(trimmed)
        .map_err(|_| "Enter a valid domain like example.com.".to_owned())?;
    if super::recognition::denylists::is_freemail_domain(&domain) {
        return Err(format!(
            "\"{trimmed}\" is a personal email domain and can't be added as a team domain"
        ));
    }
    Ok(domain)
}

/// Adds a normalized team domain if it is valid, non-personal, and not already listed.
pub fn add_team_domain(domains: &mut Vec<String>, raw: &str) -> Result<bool, String> {
    let domain = normalize_team_domain(raw)?;
    if domains.iter().any(|existing| existing == &domain) {
        return Ok(false);
    }
    domains.push(domain);
    Ok(true)
}

/// Removes a domain from `domains` case-insensitively. Returns whether anything was removed.
pub fn remove_team_domain(domains: &mut Vec<String>, target: &str) -> bool {
    let before = domains.len();
    let needle = target.trim().to_ascii_lowercase();
    domains.retain(|existing| existing.to_ascii_lowercase() != needle);
    domains.len() != before
}

/// Result of comparing a person's known email addresses against normalized team domains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DomainMatch {
    None,
    Team,
    Mixed,
}

/// Classifies all non-personal email addresses for a person against normalized team domains.
pub fn classify_emails_for_team_domains(
    emails: &[String],
    normalized_team_domains: &[String],
) -> DomainMatch {
    if normalized_team_domains.is_empty() {
        return DomainMatch::None;
    }
    let mut saw_team = false;
    let mut saw_other_company = false;
    for email in emails {
        let Some((_, domain)) = super::recognition::denylists::split_email(email) else {
            continue;
        };
        if super::recognition::denylists::is_freemail_domain(&domain) {
            continue;
        }
        if normalized_team_domains.iter().any(|entry| entry == &domain) {
            saw_team = true;
        } else {
            saw_other_company = true;
        }
        if saw_team && saw_other_company {
            return DomainMatch::Mixed;
        }
    }
    match (saw_team, saw_other_company) {
        (true, false) => DomainMatch::Team,
        (true, true) => DomainMatch::Mixed,
        _ => DomainMatch::None,
    }
}

fn strip_brackets(text: &str) -> String {
    let mut depth = 0usize;
    text.chars()
        .filter(|c| match c {
            '(' | '[' | '{' => {
                depth += 1;
                false
            }
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect()
}

pub fn key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
fn meeting_key(m: &Meeting) -> String {
    format!("{}/{}", m.device.as_deref().unwrap_or("local"), m.id)
}
fn named(name: &str) -> bool {
    let k = key(name);
    !k.is_empty()
        && !matches!(k.as_str(), "you" | "me" | "them" | "unknown")
        && !k.starts_with("speaker ")
        && !is_number_label(&k)
        && !k.starts_with("them-")
}
fn names(m: &Meeting, teams: &Teams, affiliations: &Affiliations) -> BTreeSet<String> {
    m.summary
        .people
        .iter()
        .map(String::as_str)
        .filter(|n| named(n))
        .map(|n| affiliations.owner_name(n, teams))
        .collect()
}

/// Freeze the already-present corpus once. Only new ids created after this rollout
/// make people eligible; opening People never reclassifies an old meeting.
pub fn initialize(prefs: &mut UiPrefs, meetings: &[Meeting]) -> bool {
    if prefs.people_existing_meetings.is_some() && prefs.people_since_ms.is_some() {
        return false;
    }
    prefs
        .people_existing_meetings
        .get_or_insert_with(|| meetings.iter().map(meeting_key).collect());
    prefs.people_since_ms = Some(chrono::Local::now().timestamp_millis());
    true
}

#[derive(Debug, PartialEq, Eq)]
pub struct RosterTeam {
    pub id: String,
    pub name: String,
}

/// Evidence that leaves a person's side uncertain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuggestionEvidence {
    RosterName(String),
    ConflictingSides,
    MixedDomains,
}

pub struct Person {
    pub name: String,
    pub aliases: Vec<String>,
    pub team: Option<RosterTeam>,
    pub meetings: usize,
    pub last_seen: Option<NaiveDate>,
    pub open: usize,
    pub side: Option<Side>,
    pub company: Option<String>,
    pub is_self: bool,
    pub suggested: bool,
    pub suggestion: Option<SuggestionEvidence>,
    pub manual_side: bool,
}

pub fn roster_with_domains(
    meetings: &[Meeting],
    teams: &Teams,
    tasks: &[TaskItem],
    prefs: &UiPrefs,
    affiliations: &Affiliations,
    team_domains: &[String],
    mut emails_for: impl FnMut(&str) -> Vec<String>,
) -> Vec<Person> {
    let Some(existing) = &prefs.people_existing_meetings else {
        return Vec::new();
    };
    let Some(since) = prefs.people_since_ms else {
        return Vec::new();
    };
    let eligible: BTreeSet<_> = meetings
        .iter()
        .filter(|m| {
            !existing.contains(&meeting_key(m))
                && m.started.is_some_and(|d| d.timestamp_millis() >= since)
        })
        .flat_map(|m| names(m, teams, affiliations))
        .map(|n| key(&n))
        .collect();
    if eligible.is_empty() {
        return Vec::new();
    }
    let normalized_domains: Vec<String> = team_domains
        .iter()
        .filter_map(|entry| super::orgs::normalize_domain(entry).ok())
        .collect();
    let mut people = BTreeMap::<String, Person>::new();
    for m in meetings {
        // Multiple aliases of one person still count once per meeting.
        let mut seen = BTreeSet::new();
        for name in names(m, teams, affiliations) {
            let id = key(&name);
            if !eligible.contains(&id) || !seen.insert(id.clone()) {
                continue;
            }
            let person = match people.entry(id) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let domain_match = if normalized_domains.is_empty() {
                        DomainMatch::None
                    } else {
                        classify_emails_for_team_domains(&emails_for(&name), &normalized_domains)
                    };
                    let domain_matches_team = domain_match == DomainMatch::Team;
                    let side =
                        affiliations.side_with_domain(&name, teams, prefs, domain_matches_team);
                    let suggestion = affiliations.suggestion_evidence_with_domain_match(
                        &name,
                        teams,
                        prefs,
                        domain_match,
                    );
                    let suggested = suggestion.is_some();
                    entry.insert(Person {
                        aliases: affiliations.aliases_for(&name, teams),
                        company: (side == Some(Side::OurTeam))
                            .then_some(affiliations.company.as_deref())
                            .flatten()
                            .map(str::to_owned),
                        suggested,
                        suggestion,
                        manual_side: affiliations.manual_side(&name, teams, prefs).is_some(),
                        is_self: affiliations.is_self(&name, teams),
                        team: teams
                            .resolve_team(Some(&name), None)
                            .map(|team| RosterTeam {
                                id: team.id.clone(),
                                name: team.name.clone(),
                            }),
                        name,
                        side,
                        meetings: 0,
                        last_seen: None,
                        open: 0,
                    })
                }
            };
            person.meetings += 1;
            person.last_seen = person.last_seen.max(m.started.map(|d| d.date_naive()));
        }
    }
    for t in tasks.iter().filter(|t| !t.done) {
        if let Some(owner) = &t.owner {
            let id = key(&affiliations.owner_name(owner, teams));
            if let Some(person) = people.get_mut(&id) {
                person.open += 1;
            }
        }
    }
    people.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::super::Team;
    use super::*;
    fn meetings() -> Vec<Meeting> {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("100-1");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Old meeting","people":["Old Only","Alex C","You"]}"#,
        )
        .unwrap();
        std::fs::write(folder.join("manifest.json"), r#"{"created_at_ms":1000}"#).unwrap();
        let (meetings, _) = super::super::scan_in(root.path());
        meetings
    }
    fn meeting_with_people(base: &Meeting, id: &str, people: &[&str]) -> Meeting {
        let mut meeting = base.clone();
        meeting.id = id.into();
        meeting.started = Some(chrono::Local::now());
        meeting.summary.people = people.iter().map(|name| (*name).to_owned()).collect();
        meeting
    }
    fn affiliations() -> Affiliations {
        let mut result = Affiliations {
            your_name: "Casey Morgan".into(),
            company: Some("Example Company".into()),
            notice: None,
            ..Default::default()
        };
        result.set_members(
            Affiliations::parse_members(
                "# Team\n\n| Person | Role |\n|---|---|\n| Avery Reed / Avery R / A. Reed | Engineer |\n| Blake Bell, Drew Day | Designer |\n\nOutside contact: Jordan Guest",
            )
            .unwrap(),
        );
        result
    }

    #[test]
    fn number_labels_are_never_people_or_task_owners() {
        let base = meetings().remove(0);
        let labels = ["Speaker 1", "Speaker_1", "speaker 12"];
        let mut people = labels.to_vec();
        people.extend(["Mira Fennick", "Sam Speaker"]);
        let meeting = meeting_with_people(&base, "numbered-1", &people);
        let mut overrides = super::super::Overrides::default();
        for owner in labels.iter().chain(&["Mira Fennick"]) {
            let task = serde_json::json!({"id": owner, "task": "Send it", "owner": owner});
            overrides.manual.push(serde_json::from_value(task).unwrap());
        }
        let tasks = super::super::build_tasks(
            &[],
            &Default::default(),
            &Default::default(),
            &overrides,
            &Default::default(),
        );
        let teams = Teams {
            teams: vec![Team {
                id: "core".into(),
                name: "Core".into(),
                members: vec!["Mira Fennick".into()],
                aliases: BTreeMap::from([("Speaker 1".into(), "Mira Fennick".into())]),
            }],
        };
        let prefs = UiPrefs {
            people_existing_meetings: Some(Default::default()),
            people_since_ms: Some(0),
            ..Default::default()
        };
        let evidence = affiliations();
        let roster =
            roster_with_domains(&[meeting], &teams, &tasks, &prefs, &evidence, &[], |_| {
                Vec::new()
            });
        let shown: Vec<_> = roster.iter().map(|p| (p.name.as_str(), p.open)).collect();
        assert_eq!(shown, [("Mira Fennick", 1), ("Sam Speaker", 0)]);
        for label in labels {
            assert!(!named(label), "{label}");
            assert_eq!(evidence.owner_name(label, &teams), label);
            assert!(!evidence.is_self(label, &teams), "{label}");
        }
    }

    #[test]
    fn identity_does_not_load_roster_or_resolve_repository() {
        let mut config = Config::default();
        config.knowledge_base.repo_path = "//unreachable/synthetic".into();
        config.knowledge_base.people_roster_source = "roster.md".into();
        let value = Affiliations::identity(&config);
        assert!(value.members.is_empty());
        assert!(value.notice.is_none());
    }

    #[test]
    fn cache_key_tracks_repo_resolved_commit_and_roster_path() {
        let mut cache = RosterCache::default();
        let now = Instant::now();
        let base = RosterKey {
            repo: "synthetic-a".into(),
            commit: "a".repeat(40),
            path: "people.md".into(),
        };
        cache.read(base.clone(), now, || RosterRead::Rows(Vec::new()));
        cache.read(base.clone(), now, || {
            panic!("warm refresh must not read roster")
        });
        assert_eq!(cache.reads, 1);
        for changed in [
            RosterKey {
                repo: "synthetic-b".into(),
                ..base.clone()
            },
            RosterKey {
                commit: "b".repeat(40),
                ..base.clone()
            },
            RosterKey {
                path: "other.md".into(),
                ..base
            },
        ] {
            cache.read(changed, now, || RosterRead::Rows(Vec::new()));
        }
        assert_eq!(cache.reads, 4);
    }

    #[test]
    fn failed_roster_read_retries_after_backoff_and_recovers() {
        let mut cache = RosterCache::default();
        let now = Instant::now();
        let key = RosterKey {
            repo: "synthetic".into(),
            commit: "a".repeat(40),
            path: "people.md".into(),
        };
        assert!(
            cache
                .read(key.clone(), now, || RosterRead::Failed)
                .is_none()
        );
        for elapsed in [0, 1, 59] {
            assert!(
                cache
                    .read(key.clone(), now + Duration::from_secs(elapsed), || {
                        panic!("failed roster must not read again before backoff")
                    })
                    .is_none(),
                "elapsed {elapsed}"
            );
        }
        assert_eq!(cache.reads, 1);
        let rows = cache
            .read(key.clone(), now + ROSTER_RETRY, || {
                RosterRead::Rows(vec![RosterRow::default()])
            })
            .expect("failed read retries after backoff");
        assert_eq!(rows.len(), 1);
        assert_eq!(cache.reads, 2);
        assert!(
            cache
                .read(key, now + ROSTER_RETRY, || {
                    panic!("successful retry must stay cached")
                })
                .is_some()
        );
        assert_eq!(cache.reads, 2);
    }

    #[test]
    fn readable_roster_without_a_table_is_read_once_per_key() {
        let mut cache = RosterCache::default();
        let now = Instant::now();
        let key = RosterKey {
            repo: "synthetic".into(),
            commit: "a".repeat(40),
            path: "people.md".into(),
        };
        assert!(
            cache
                .read(key.clone(), now, || RosterRead::NoTable)
                .is_none()
        );
        assert!(
            cache
                .read(
                    key.clone(),
                    now + ROSTER_RETRY + Duration::from_secs(1),
                    || panic!("readable roster without a table must not read again"),
                )
                .is_none()
        );
        assert_eq!(cache.reads, 1);
        let changed = RosterKey {
            path: "other.md".into(),
            ..key
        };
        assert!(cache.read(changed, now, || RosterRead::NoTable).is_none());
        assert_eq!(cache.reads, 2);
    }

    #[test]
    fn local_revision_resolution_handles_loose_packed_and_worktree_refs() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let git = repo.join(".git");
        std::fs::create_dir_all(git.join("refs/remotes/origin")).unwrap();
        let mut kb = super::super::config::KnowledgeBase::default();
        kb.repo_path = repo.to_str().unwrap().into();
        kb.revision = "origin/main".into();
        kb.source_roots = vec!["docs".into()];
        kb.people_roster_source = "people.md".into();
        let loose = git.join("refs/remotes/origin/main");
        std::fs::write(&loose, "a".repeat(40)).unwrap();
        assert_eq!(RosterKey::resolve(&kb).unwrap().commit, "a".repeat(40));
        std::fs::remove_file(loose).unwrap();
        std::fs::write(
            git.join("packed-refs"),
            format!("{} refs/remotes/origin/main\n", "b".repeat(40)),
        )
        .unwrap();
        assert_eq!(RosterKey::resolve(&kb).unwrap().commit, "b".repeat(40));
        let worktree = root.path().join("lane");
        std::fs::create_dir_all(&worktree).unwrap();
        let lane = git.join("worktrees/lane");
        std::fs::create_dir_all(&lane).unwrap();
        std::fs::write(lane.join("commondir"), "../..").unwrap();
        std::fs::write(worktree.join(".git"), format!("gitdir: {}", lane.display())).unwrap();
        kb.repo_path = worktree.to_str().unwrap().into();
        assert_eq!(RosterKey::resolve(&kb).unwrap().commit, "b".repeat(40));
    }

    #[test]
    fn roster_resolves_without_knowledge_source_roots() {
        let root = tempfile::tempdir().unwrap();
        let refs = root.path().join(".git/refs/remotes/origin");
        std::fs::create_dir_all(&refs).unwrap();
        std::fs::write(refs.join("main"), "c".repeat(40)).unwrap();
        let mut kb = super::super::config::KnowledgeBase::default();
        kb.repo_path = root.path().to_str().unwrap().into();
        kb.revision = "origin/main".into();
        kb.people_roster_source = " people.md ".into();
        assert!(kb.validate().is_err());
        let key = RosterKey::resolve(&kb).unwrap();
        assert_eq!(key.commit, "c".repeat(40));
        assert_eq!(key.path, "people.md");
    }

    #[test]
    fn yaml_is_unsupported_without_a_permanent_notice() {
        let mut config = Config::default();
        config.features.memory = true;
        config.knowledge_base.people_roster_source = "people.yaml".into();
        let value = Affiliations::load(&config);
        assert!(value.notice.is_none());
        assert!(value.members.is_empty());
    }

    #[test]
    fn unconfigured_roster_has_no_notice() {
        for source in ["", "   "] {
            let mut config = Config::default();
            config.features.memory = true;
            config.knowledge_base.people_roster_source = source.into();
            let value = Affiliations::load(&config);
            assert!(value.notice.is_none(), "source {source:?}");
            assert!(value.members.is_empty());
        }
        let mut config = Config::default();
        config.features.memory = true;
        config.knowledge_base.repo_path = "   ".into();
        config.knowledge_base.people_roster_source = "people.md".into();
        let value = Affiliations::load(&config);
        assert!(value.notice.is_none());
        assert!(value.members.is_empty());
    }

    #[test]
    fn load_reads_a_markdown_roster_from_the_configured_remote_revision() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new(if cfg!(windows) { "git.exe" } else { "git" })
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "Synthetic"]);
        git(&["config", "user.email", "fixture@example.invalid"]);
        std::fs::write(
            repo.join("people.md"),
            "# Team\n\n| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |\n| Blake Bell | Designer | |\n",
        )
        .unwrap();
        git(&["add", "people.md"]);
        git(&["commit", "-qm", "roster"]);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let mut config = Config::default();
        config.features.memory = true;
        config.knowledge_base.repo_path = repo.to_str().unwrap().into();
        config.knowledge_base.revision = "origin/main".into();
        config.knowledge_base.people_roster_source = "people.md".into();
        let value = Affiliations::load(&config);
        assert!(value.notice.is_none());
        assert_eq!(value.members.len(), 2);
        assert!(value.members[0].names.contains(&key("Avery Reed")));
        assert!(value.members[0].names.contains(&key("Avery R")));
        assert!(value.members[1].names.contains(&key("Blake Bell")));
    }

    #[test]
    fn suggestion_evidence_returns_the_roster_spelling_and_stops_after_a_manual_answer() {
        let config = Config::default();
        let teams = Teams::default();
        let mut prefs = UiPrefs::default();
        let evidence = Affiliations::with_roster(
            &config,
            "| Person | Role |\n|---|---|\n| jAmIe | Designer |",
        );
        let expected = Some(SuggestionEvidence::RosterName("jAmIe".into()));
        assert_eq!(
            evidence.suggestion_evidence("Jamie", &teams, &prefs),
            expected
        );
        let aliasing = Teams {
            teams: vec![Team {
                id: "team".into(),
                name: "Team".into(),
                members: vec!["Jamie Vale".into()],
                aliases: BTreeMap::from([
                    ("Jamie".into(), "Jamie Vale".into()),
                    ("Jamie V".into(), "Jamie Vale".into()),
                ]),
            }],
        };
        assert_eq!(
            evidence.suggestion_evidence("Jamie V", &aliasing, &prefs),
            None
        );
        prefs.people_sides.insert(key("Jamie"), Side::OurTeam);
        assert_eq!(evidence.suggestion_evidence("Jamie", &teams, &prefs), None);
        assert!(!evidence.suggested("Jamie", &teams, &prefs));
    }

    #[test]
    fn suggestion_evidence_reports_conflicting_saved_sides_until_settled() {
        let config = Config::default();
        let affiliations = Affiliations::identity(&config);
        let teams = Teams {
            teams: vec![Team {
                id: "team".into(),
                name: "Team".into(),
                members: vec!["Avery Reed".into()],
                aliases: BTreeMap::from([
                    ("Avery".into(), "Avery Reed".into()),
                    ("Avery R".into(), "Avery Reed".into()),
                ]),
            }],
        };
        let mut prefs = UiPrefs::default();
        prefs.people_sides.insert(key("Avery"), Side::OurTeam);
        prefs.people_sides.insert(key("Avery R"), Side::External);
        assert_eq!(affiliations.manual_side("Avery Reed", &teams, &prefs), None);
        assert_eq!(
            affiliations.suggestion_evidence("Avery Reed", &teams, &prefs),
            Some(SuggestionEvidence::ConflictingSides)
        );
        assert!(affiliations.suggested("Avery Reed", &teams, &prefs));

        let listed = Affiliations::with_roster(
            &config,
            "| Person | Role | Aliases |\n|---|---|---|\n| Pat Lee | Designer | Pat, Pat L |",
        );
        prefs.people_sides.insert(key("Pat"), Side::OurTeam);
        prefs.people_sides.insert(key("Pat L"), Side::External);
        assert_eq!(
            listed.suggestion_evidence("Pat Lee", &Teams::default(), &prefs),
            Some(SuggestionEvidence::ConflictingSides)
        );

        let root = tempfile::tempdir().unwrap();
        prefs
            .save_person_side(
                root.path(),
                "Avery Reed",
                &teams,
                &affiliations,
                Some(Side::External),
            )
            .unwrap();
        let reloaded = UiPrefs::load(root.path());
        assert_eq!(
            affiliations.suggestion_evidence("Avery Reed", &teams, &reloaded),
            None
        );
        assert!(!affiliations.suggested("Avery Reed", &teams, &reloaded));
        assert_eq!(
            affiliations.manual_side("Avery Reed", &teams, &reloaded),
            Some(Side::External)
        );
    }

    #[test]
    fn malformed_roster_keeps_a_quiet_diagnostic_for_settings() {
        let mut config = Config::default();
        config.features.memory = true;
        config.knowledge_base.repo_path = "/unreachable/synthetic".into();
        config.knowledge_base.revision = "origin/main".into();
        config.knowledge_base.people_roster_source = "people.md".into();
        let value = Affiliations::load(&config);
        assert!(value.members.is_empty());
        let diagnostic = value
            .notice
            .expect("configured but unreadable roster keeps a diagnostic");
        assert!(diagnostic.contains("Could not read"));
    }

    #[test]
    fn roster_is_not_applied_while_memory_is_off() {
        let mut config = Config::default();
        config.features.memory = false;
        config.knowledge_base.repo_path = "/unreachable/synthetic".into();
        config.knowledge_base.revision = "origin/main".into();
        config.knowledge_base.people_roster_source = "people.md".into();
        let value = Affiliations::load(&config);
        assert!(value.members.is_empty());
        assert!(
            value.notice.is_none(),
            "no diagnostic without a reachable setting"
        );
    }

    #[test]
    fn first_name_only_is_a_suggestion_until_manually_confirmed() {
        let mut evidence = Affiliations::default();
        evidence.set_members(
            Affiliations::parse_members("| Person | Role |\n|---|---|\n| Avery | Engineer |")
                .unwrap(),
        );
        let teams = Teams::default();
        let mut prefs = UiPrefs::default();
        assert_eq!(evidence.side("Avery", &teams, &prefs), None);
        assert!(evidence.suggested("Avery", &teams, &prefs));
        prefs.people_sides.insert(key("Avery"), Side::OurTeam);
        assert_eq!(evidence.side("Avery", &teams, &prefs), Some(Side::OurTeam));
        assert!(!evidence.suggested("Avery", &teams, &prefs));
    }

    #[test]
    fn roster_schema_and_brackets_exclude_contacts_and_annotations() {
        let rows = Affiliations::parse_members("| Name | Company |\n|---|---|\n| Guest Person | Example |\n\n| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed (External Adviser) [Firm Name] | Engineer | AR |\n\n| Person | Role |\n|---|---|\n| Later Person | Adviser |").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].names,
            BTreeSet::from([key("Avery Reed"), key("AR")])
        );
        assert!(!rows[0].names.contains(&key("Firm Name")));
    }

    #[test]
    fn manual_external_hides_inferred_company() {
        let mut input = meetings();
        input[0].summary.people = vec!["Avery Reed".into()];
        let mut prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..Default::default()
        };
        prefs.people_sides.insert(key("Avery Reed"), Side::External);
        let people = roster_with_domains(
            &input,
            &Teams::default(),
            &[],
            &prefs,
            &affiliations(),
            &[],
            |_| Vec::new(),
        );
        assert_eq!(people[0].company, None);
        assert!(people[0].manual_side);
    }

    #[test]
    fn owner_identity_and_microphone_labels_are_self() {
        let evidence = affiliations();
        let teams = Teams::default();
        for name in [" CASEY  Morgan ", "You", "me"] {
            assert!(evidence.is_self(name, &teams));
            assert_eq!(
                evidence.side(name, &teams, &UiPrefs::default()),
                Some(Side::OurTeam)
            );
            assert_eq!(evidence.company_for(name, &teams), Some("Example Company"));
        }
        assert!(!Affiliations::default().is_self("Casey Morgan", &teams));
        assert!(!evidence.is_self("Them", &teams));
    }

    #[test]
    fn short_owner_name_requires_explicit_unambiguous_roster_evidence() {
        let mut evidence = affiliations();
        assert!(!evidence.is_self("Casey", &Teams::default()));
        evidence.members.push(RosterRow {
            names: BTreeSet::from([key("Casey"), key("Casey M")]),
            ..Default::default()
        });
        assert!(evidence.is_self("CASEY", &Teams::default()));
        assert!(!evidence.is_self("Case", &Teams::default()));
        evidence.members.push(RosterRow {
            names: BTreeSet::from([key("Casey Bell")]),
            ..Default::default()
        });
        assert!(!evidence.is_self("Casey", &Teams::default()));
    }

    #[test]
    fn roster_matches_only_exact_normalized_names_and_explicit_aliases() {
        let evidence = affiliations();
        for name in [
            "AVERY  REED",
            "avery r",
            "A. Reed",
            "Blake Bell",
            "Drew Day",
        ] {
            assert_eq!(
                evidence.side(name, &Teams::default(), &UiPrefs::default()),
                Some(Side::OurTeam)
            );
            assert_eq!(
                evidence.company_for(name, &Teams::default()),
                Some("Example Company")
            );
        }
    }

    #[test]
    fn manual_side_wins_over_roster_and_self_without_mutating_preferences() {
        let evidence = affiliations();
        let mut prefs = UiPrefs::default();
        for name in ["Avery Reed", "Casey Morgan"] {
            prefs.people_sides.insert(key(name), Side::External);
        }
        let before = prefs.clone();
        for _ in 0..2 {
            for name in ["Avery Reed", "Casey Morgan"] {
                assert_eq!(
                    evidence.side(name, &Teams::default(), &prefs),
                    Some(Side::External)
                );
            }
        }
        assert_eq!(prefs, before);
    }

    #[test]
    fn unknown_people_roles_and_partial_names_stay_unassigned() {
        let evidence = affiliations();
        for name in [
            "Avery",
            "Avery Reed Guest",
            "Jordan Guest",
            "Engineer",
            "someone@example.test",
            "",
        ] {
            assert_eq!(
                evidence.side(name, &Teams::default(), &UiPrefs::default()),
                None
            );
            assert_eq!(evidence.company_for(name, &Teams::default()), None);
        }
        assert!(Affiliations::parse_members("Avery Reed is on the team").is_none());
    }

    #[test]
    fn knowledge_base_aliases_share_one_person_and_count_once_on_people_tabs() {
        let mut input = meetings();
        let prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..Default::default()
        };
        input[0] = meeting_with_people(&input[0], "kb-alias-full", &["Avery Reed"]);
        input.push(meeting_with_people(
            &input[0],
            "kb-alias-short",
            &[" AVERY   r "],
        ));
        let evidence = Affiliations::with_roster(
            &Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
        );
        let people = roster_with_domains(
            &input,
            &Teams::default(),
            &[],
            &prefs,
            &evidence,
            &[],
            |_| Vec::new(),
        );
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].name, "Avery Reed");
        assert_eq!(people[0].meetings, 2);
        assert_eq!(people[0].side, Some(Side::OurTeam));
        let everyone = people.len();
        let our_team = people
            .iter()
            .filter(|person| person.side == Some(Side::OurTeam))
            .count();
        assert_eq!((everyone, our_team), (1, 1));
    }

    #[test]
    fn ambiguous_knowledge_base_aliases_never_merge_different_people() {
        let mut input = meetings();
        input[0] = meeting_with_people(&input[0], "ambiguous-full", &["Avery Reed"]);
        input.push(meeting_with_people(
            &input[0],
            "ambiguous-alias",
            &["Avery R"],
        ));
        input.push(meeting_with_people(
            &input[0],
            "ambiguous-other",
            &["Blake Bell"],
        ));
        let prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..Default::default()
        };
        let evidence = Affiliations::with_roster(
            &Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |\n| Blake Bell | Designer | Avery R |",
        );
        let people = roster_with_domains(
            &input,
            &Teams::default(),
            &[],
            &prefs,
            &evidence,
            &[],
            |_| Vec::new(),
        );
        let keys: Vec<_> = people.iter().map(|person| key(&person.name)).collect();
        assert_eq!(
            keys,
            vec![key("Avery R"), key("Avery Reed"), key("Blake Bell")]
        );
        assert!(people.iter().all(|person| person.meetings == 1));
    }

    #[test]
    fn local_teams_alias_wins_over_a_knowledge_base_alias() {
        let mut input = meetings();
        input[0] = meeting_with_people(&input[0], "local-alias", &["Avery R"]);
        let prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..Default::default()
        };
        let evidence = Affiliations::with_roster(
            &Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
        );
        let teams = Teams {
            teams: vec![super::super::Team {
                id: String::new(),
                name: "Design".into(),
                members: vec!["Avery Stone".into()],
                aliases: BTreeMap::from([("Avery R".into(), "Avery Stone".into())]),
            }],
        };
        let people =
            roster_with_domains(&input, &teams, &[], &prefs, &evidence, &[], |_| Vec::new());
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].name, "Avery Stone");
        assert_eq!(
            people[0].team.as_ref().map(|team| team.name.as_str()),
            Some("Design")
        );
    }

    #[test]
    fn an_alias_matching_another_person_full_name_stays_unmerged() {
        let mut input = meetings();
        input[0] = meeting_with_people(&input[0], "full-name", &["Avery Reed"]);
        input.push(meeting_with_people(
            &input[0],
            "alias-full-name",
            &["Avery R"],
        ));
        let prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..Default::default()
        };
        let evidence = Affiliations::with_roster(
            &Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |\n| Avery R | Designer | |",
        );
        let people = roster_with_domains(
            &input,
            &Teams::default(),
            &[],
            &prefs,
            &evidence,
            &[],
            |_| Vec::new(),
        );
        let keys: Vec<_> = people.iter().map(|person| key(&person.name)).collect();
        assert_eq!(keys, vec![key("Avery R"), key("Avery Reed")]);
        assert!(people.iter().all(|person| person.meetings == 1));
    }

    #[test]
    fn existing_people_get_projected_affiliation_idempotently() {
        let mut meetings = meetings();
        meetings[0].summary.people = vec![
            "Casey Morgan".into(),
            "Avery R".into(),
            "Jordan Guest".into(),
        ];
        let prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..Default::default()
        };
        let evidence = affiliations();
        for _ in 0..2 {
            let people = roster_with_domains(
                &meetings,
                &Teams::default(),
                &[],
                &prefs,
                &evidence,
                &[],
                |_| Vec::new(),
            );
            assert_eq!(people.len(), 3);
            let owner = people.iter().find(|p| p.name == "Casey Morgan").unwrap();
            assert!(owner.is_self);
            assert_eq!(owner.side, Some(Side::OurTeam));
            let teammate = people.iter().find(|p| p.name == "Avery R").unwrap();
            assert_eq!(teammate.side, Some(Side::OurTeam));
            assert_eq!(teammate.company.as_deref(), Some("Example Company"));
            assert_eq!(
                people
                    .iter()
                    .find(|p| p.name == "Jordan Guest")
                    .unwrap()
                    .side,
                None
            );
        }
        assert!(prefs.people_sides.is_empty());
    }

    #[test]
    fn old_people_wait_for_a_new_meeting_and_aliases_share_history() {
        let mut meetings = meetings();
        assert_eq!(meetings.len(), 1);
        let teams = Teams {
            teams: vec![super::super::Team {
                id: String::new(),
                name: "Design".into(),
                members: vec!["Alex Chen".into()],
                aliases: BTreeMap::from([("Alex C".into(), "Alex Chen".into())]),
            }],
        };
        let mut prefs = UiPrefs::default();
        assert!(initialize(&mut prefs, &meetings));
        assert!(!initialize(&mut prefs, &[]));
        assert!(
            roster_with_domains(
                &meetings,
                &teams,
                &[],
                &prefs,
                &Affiliations::default(),
                &[],
                |_| Vec::new(),
            )
            .is_empty()
        );
        let mut new = meetings[0].clone();
        new.id = "101-1".into();
        new.started = Some(chrono::Local::now());
        new.summary.people = vec!["Alex Chen".into(), "Alex C".into(), "New Person".into()];
        new.summary.todo.push(super::super::Todo {
            owner: Some("Old Only".into()),
            ..Default::default()
        });
        meetings.push(new);
        let mut late_old = meetings[0].clone();
        late_old.id = "late-old".into();
        late_old.summary.people = vec!["Late Old".into()];
        meetings.push(late_old);
        let people = roster_with_domains(
            &meetings,
            &teams,
            &[],
            &prefs,
            &Affiliations::default(),
            &[],
            |_| Vec::new(),
        );
        assert_eq!(people.len(), 2);
        assert_eq!(people[0].name, "Alex Chen");
        assert_eq!(people[0].meetings, 2);
        assert_eq!(people[0].aliases, ["Alex C"]);
        assert_eq!(people[0].side, Some(Side::OurTeam));
        prefs.people_sides.insert(key("Alex Chen"), Side::External);
        assert_eq!(
            roster_with_domains(
                &meetings,
                &teams,
                &[],
                &prefs,
                &Affiliations::default(),
                &[],
                |_| Vec::new(),
            )[0]
            .side,
            Some(Side::External)
        );
        let restored: UiPrefs =
            serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert_eq!(restored, prefs);
    }

    #[test]
    fn knowledge_base_aliases_attach_uniquely_and_exclude_ambiguous_or_claimed() {
        let mut input = meetings();
        input[0] = meeting_with_people(&input[0], "kb-a", &["Avery Reed"]);
        input.push(meeting_with_people(&input[0], "kb-b", &["Blake Bell"]));
        input.push(meeting_with_people(&input[0], "kb-s", &["Avery Stone"]));
        input.push(meeting_with_people(&input[0], "kb-amb", &["Shared A"]));
        let prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..Default::default()
        };
        let evidence = Affiliations::with_roster(
            &Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | A. Reed / Shared A / Local A |\n| Blake Bell | Designer | Shared A |",
        );
        let teams = Teams {
            teams: vec![Team {
                id: String::new(),
                name: "Design".into(),
                members: vec!["Avery Stone".into()],
                aliases: BTreeMap::from([("Local A".into(), "Avery Stone".into())]),
            }],
        };
        let people =
            roster_with_domains(&input, &teams, &[], &prefs, &evidence, &[], |_| Vec::new());
        let avery = people.iter().find(|p| p.name == "Avery Reed").unwrap();
        assert_eq!(avery.aliases, vec!["a. reed".to_owned()]);
        let blake = people.iter().find(|p| p.name == "Blake Bell").unwrap();
        assert!(blake.aliases.is_empty());
        let stone = people.iter().find(|p| p.name == "Avery Stone").unwrap();
        assert_eq!(stone.aliases, vec!["Local A".to_owned()]);
        let shared = people.iter().find(|p| p.name == "Shared A").unwrap();
        assert!(shared.aliases.is_empty());
    }

    #[test]
    fn manual_side_preserves_alias_choices_with_canonical_precedence() {
        let mut input = meetings();
        input[0] = meeting_with_people(&input[0], "side-a", &["Avery Reed"]);
        let evidence = Affiliations::with_roster(
            &Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R / A. Reed |",
        );
        let teams = Teams::default();
        let mut prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..Default::default()
        };
        prefs.people_sides.insert(key("Avery R"), Side::External);
        let before = prefs.clone();
        let people =
            roster_with_domains(&input, &teams, &[], &prefs, &evidence, &[], |_| Vec::new());
        assert_eq!(people[0].side, Some(Side::External));
        assert!(people[0].manual_side);
        assert_eq!(prefs, before);

        prefs.people_sides.insert(key("A. Reed"), Side::OurTeam);
        let people =
            roster_with_domains(&input, &teams, &[], &prefs, &evidence, &[], |_| Vec::new());
        assert_eq!(evidence.manual_side("Avery Reed", &teams, &prefs), None);
        assert_eq!(people[0].side, Some(Side::OurTeam));
        assert!(!people[0].manual_side);

        prefs.people_sides.insert(key("Avery Reed"), Side::External);
        let before = prefs.clone();
        let people =
            roster_with_domains(&input, &teams, &[], &prefs, &evidence, &[], |_| Vec::new());
        assert_eq!(
            evidence.manual_side("Avery Reed", &teams, &prefs),
            Some(Side::External)
        );
        assert_eq!(people[0].side, Some(Side::External));
        assert!(people[0].manual_side);
        assert_eq!(prefs, before);

        prefs.people_sides.insert(key("Avery Reed"), Side::OurTeam);
        assert_eq!(
            evidence.manual_side("Avery Reed", &teams, &prefs),
            Some(Side::OurTeam)
        );
    }

    #[test]
    fn owner_name_alias_marks_merged_person_as_self_unless_ambiguous() {
        let teams = Teams::default();
        let mut evidence = Affiliations::with_roster(
            &Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
        );
        evidence.your_name = "Avery R".into();
        assert!(evidence.is_self("Avery Reed", &teams));
        assert!(evidence.is_self("Avery R", &teams));
        assert!(!evidence.is_self("Blake Bell", &teams));

        let mut ambiguous = Affiliations::with_roster(
            &Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |\n| Avery Roe | Designer | Avery R |",
        );
        ambiguous.your_name = "Avery R".into();
        assert!(!ambiguous.is_self("Avery Reed", &teams));
        assert!(!ambiguous.is_self("Avery Roe", &teams));
    }

    #[test]
    fn owner_name_is_idempotent_across_local_and_knowledge_base_chains() {
        let mut teams = Teams::default();
        teams.teams.push(super::super::Team {
            id: "eng".into(),
            name: "Engineering".into(),
            members: vec!["Avery Stone".into()],
            aliases: BTreeMap::from([
                ("A. Stone".into(), "Avery Stone".into()),
                ("Avery Reed".into(), "Avery Stone".into()),
            ]),
        });
        let mut evidence = Affiliations::with_roster(
            &Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | A. Reed |\n| Blake Bell | Designer | B. Bell |\n| Casey Roe | Ops | Shared Alias |\n| Drew Day | QA | Shared Alias |",
        );
        evidence.company = Some("Example Company".into());
        assert_eq!(evidence.owner_name("A. Reed", &teams), "Avery Stone");
        assert_eq!(
            evidence.company_for("A. Reed", &teams),
            evidence.company_for("Avery Stone", &teams)
        );
        for name in [
            "Avery Stone",
            "A. Stone",
            "B. Bell",
            "A. Reed",
            "Shared Alias",
            "Unknown Person",
        ] {
            let once = evidence.owner_name(name, &teams);
            let twice = evidence.owner_name(&once, &teams);
            assert_eq!(twice, once, "owner_name not idempotent for {name}");
        }
        assert_eq!(evidence.owner_name("Shared Alias", &teams), "Shared Alias");
        assert_eq!(
            evidence.owner_name("Unknown Person", &teams),
            "Unknown Person"
        );
    }

    #[test]
    fn local_claim_of_kb_alias_does_not_inherit_roster_company_or_automatic_side() {
        let teams = Teams {
            teams: vec![Team {
                id: "design".into(),
                name: "Design".into(),
                members: vec!["Blake Bell".into()],
                aliases: BTreeMap::from([("Avery R".into(), "Blake Bell".into())]),
            }],
        };
        let mut evidence = Affiliations::with_roster(
            &Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
        );
        evidence.company = Some("Example Company".into());
        assert_eq!(evidence.owner_name("Avery R", &teams), "Blake Bell");
        assert_eq!(evidence.company_for("Blake Bell", &teams), None);
        assert!(!evidence.automatic("Blake Bell", &teams));
    }

    #[test]
    fn shared_alias_with_multi_person_row_stays_ambiguous_in_both_orders() {
        let teams = Teams::default();
        for roster_text in [
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Shared A |\n| Blake Bell, Drew Day | Designer | Shared A |",
            "| Person | Role | Aliases |\n|---|---|---|\n| Blake Bell, Drew Day | Designer | Shared A |\n| Avery Reed | Engineer | Shared A |",
        ] {
            let evidence = Affiliations::with_roster(&Config::default(), roster_text);
            assert_eq!(evidence.owner_name("Shared A", &teams), "Shared A");
            assert!(
                !evidence
                    .aliases_for("Avery Reed", &teams)
                    .iter()
                    .any(|alias| key(alias) == key("Shared A"))
            );
        }
    }

    #[test]
    fn indexed_kb_aliases_match_reference_scan_across_mixed_roster() {
        let roster_text = "\
| Person | Role | Aliases |
|---|---|---|
| Avery Reed | Engineer | A. Reed / Claimed A |
| Casey Roe | Ops | Shared A |
| Drew Day | QA | Shared A |
| Morgan Lee, Quinn Park | Design | M. Lee |
| Robin | Ops | |";
        let teams = Teams {
            teams: vec![Team {
                id: "eng".into(),
                name: "Engineering".into(),
                members: vec!["Avery Stone".into(), "Blake Bell".into()],
                aliases: BTreeMap::from([
                    ("A. Stone".into(), "Avery Stone".into()),
                    ("Avery Reed".into(), "Avery Stone".into()),
                    ("Claimed A".into(), "Blake Bell".into()),
                ]),
            }],
        };
        let mut evidence = Affiliations::with_roster(&Config::default(), roster_text);
        evidence.company = Some("Example Company".into());
        let prefs = UiPrefs::default();

        let ref_teams = Teams {
            teams: evidence
                .members
                .iter()
                .flat_map(|row| {
                    let single = row.people.len() == 1;
                    row.people.values().map(move |member| {
                        let canonical = key(member);
                        Team {
                            id: String::new(),
                            name: String::new(),
                            members: vec![member.clone()],
                            aliases: if single {
                                row.aliases
                                    .iter()
                                    .filter(|alias| alias.as_str() != canonical.as_str())
                                    .map(|alias| (alias.clone(), member.clone()))
                                    .collect()
                            } else {
                                BTreeMap::new()
                            },
                        }
                    })
                })
                .collect(),
        };
        let ref_owner_name = |name: &str| {
            let local = teams.owner_name(name);
            if key(&local) != key(name)
                || teams.teams.iter().any(|t| {
                    t.members.iter().any(|m| key(m) == key(name))
                        || t.aliases.keys().any(|a| key(a) == key(name))
                })
            {
                let matches: BTreeSet<_> = teams
                    .teams
                    .iter()
                    .flat_map(|t| {
                        t.members.iter().filter(|m| {
                            key(m) == key(name)
                                || t.aliases
                                    .iter()
                                    .any(|(a, target)| key(a) == key(name) && key(target) == key(m))
                        })
                    })
                    .map(|m| key(m))
                    .collect();
                if matches.len() == 1 {
                    return local;
                }
                if matches.len() > 1 {
                    return name.to_owned();
                }
            }
            let resolved = ref_teams.owner_name(name);
            teams.owner_name(&resolved)
        };
        let ref_aliases_for = |name: &str| {
            let id = key(name);
            let mut seen = BTreeSet::new();
            let mut out = Vec::new();
            for alias in teams
                .teams
                .iter()
                .chain(ref_teams.teams.iter())
                .flat_map(|t| t.aliases.keys())
            {
                let alias_key = key(alias);
                if alias_key != id && seen.insert(alias_key) && key(&ref_owner_name(alias)) == id {
                    out.push(alias.clone());
                }
            }
            out
        };
        let ref_automatic = |name: &str| {
            let name_key = key(name);
            let owner_key = key(&ref_owner_name(name));
            evidence.members.iter().any(|row| {
                row.automatic.contains(&name_key)
                    || row.automatic.contains(&owner_key)
                    || row.people.keys().any(|person| {
                        row.automatic.contains(person) && key(&ref_owner_name(person)) == owner_key
                    })
            })
        };
        let ref_company_for = |name: &str| {
            (evidence.is_self(name, &teams) || ref_automatic(name))
                .then_some(evidence.company.as_deref())
                .flatten()
        };
        let ref_suggested = |name: &str| {
            let name_key = key(name);
            let owner_key = key(&ref_owner_name(name));
            evidence.side(name, &teams, &prefs).is_none()
                && evidence.members.iter().any(|row| {
                    row.names.contains(&name_key)
                        || row.names.contains(&owner_key)
                        || row
                            .people
                            .keys()
                            .any(|person| key(&ref_owner_name(person)) == owner_key)
                })
        };

        for candidate in [
            "Avery Reed",
            "  AVERY   reed ",
            "A. Reed",
            "  a.   rEeD ",
            "Avery Stone",
            "A. Stone",
            "Claimed A",
            "Blake Bell",
            "Casey Roe",
            "Drew Day",
            "Shared A",
            "Morgan Lee",
            "Quinn Park",
            "M. Lee",
            "Robin",
            "  rObIn  ",
            "Unknown Person",
        ] {
            assert_eq!(
                evidence.owner_name(candidate, &teams),
                ref_owner_name(candidate),
                "owner_name mismatch for {candidate:?}"
            );
            assert_eq!(
                evidence.aliases_for(candidate, &teams),
                ref_aliases_for(candidate),
                "aliases_for mismatch for {candidate:?}"
            );
            assert_eq!(
                evidence.company_for(candidate, &teams),
                ref_company_for(candidate),
                "company_for mismatch for {candidate:?}"
            );
            assert_eq!(
                evidence.suggested(candidate, &teams, &prefs),
                ref_suggested(candidate),
                "suggested mismatch for {candidate:?}"
            );
        }
    }

    #[test]
    fn team_domain_validation_rules_and_dedupe() {
        let mut domains = Vec::new();
        assert_eq!(
            add_team_domain(&mut domains, "  NORTHWIND.EXAMPLE  "),
            Ok(true)
        );
        assert_eq!(
            add_team_domain(&mut domains, "northwind.example"),
            Ok(false)
        );
        assert_eq!(domains, vec!["northwind.example"]);

        assert!(add_team_domain(&mut domains, "").is_err());
        assert!(add_team_domain(&mut domains, "not a domain").is_err());
        assert!(add_team_domain(&mut domains, "https://northwind.example").is_err());
        assert!(add_team_domain(&mut domains, "alice@northwind.example").is_err());
        assert_eq!(
            add_team_domain(&mut domains, "gmail.com"),
            Err(
                "\"gmail.com\" is a personal email domain and can't be added as a team domain"
                    .to_owned()
            )
        );
        assert_eq!(
            add_team_domain(&mut domains, "OUTLOOK.COM"),
            Err(
                "\"OUTLOOK.COM\" is a personal email domain and can't be added as a team domain"
                    .to_owned()
            )
        );
        assert_eq!(domains, vec!["northwind.example"]);

        assert!(remove_team_domain(&mut domains, "NORTHWIND.EXAMPLE"));
        assert!(!remove_team_domain(&mut domains, "missing.example"));
        assert!(domains.is_empty());
    }

    #[test]
    fn manual_side_wins_over_team_domain_and_domain_sets_our_team() {
        let base = meetings().remove(0);
        let meeting = meeting_with_people(&base, "domain-1", &["Jamie Lee", "Pat Kim"]);
        let mut prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..UiPrefs::default()
        };
        prefs.people_sides.insert(key("Pat Kim"), Side::External);
        let team_domains = vec!["northwind.example".to_owned()];
        let email_for = |name: &str| match name {
            "Jamie Lee" => vec!["jamie@NORTHWIND.EXAMPLE".to_owned()],
            "Pat Kim" => vec!["pat@northwind.example".to_owned()],
            _ => Vec::new(),
        };
        let people = roster_with_domains(
            &[meeting],
            &Teams::default(),
            &[],
            &prefs,
            &Affiliations::default(),
            &team_domains,
            email_for,
        );
        let jamie = people.iter().find(|p| p.name == "Jamie Lee").unwrap();
        let pat = people.iter().find(|p| p.name == "Pat Kim").unwrap();
        assert_eq!(jamie.side, Some(Side::OurTeam));
        assert!(!jamie.manual_side);
        assert_eq!(pat.side, Some(Side::External));
        assert!(pat.manual_side);
    }

    #[test]
    fn removing_team_domain_keeps_person_record_and_manual_choice() {
        let base = meetings().remove(0);
        let meeting = meeting_with_people(&base, "domain-2", &["Jamie Lee", "Pat Kim"]);
        let mut prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..UiPrefs::default()
        };
        prefs.people_sides.insert(key("Pat Kim"), Side::OurTeam);
        let email_for = |name: &str| match name {
            "Jamie Lee" => vec!["jamie@northwind.example".to_owned()],
            "Pat Kim" => vec!["pat@northwind.example".to_owned()],
            _ => Vec::new(),
        };
        let people = roster_with_domains(
            &[meeting],
            &Teams::default(),
            &[],
            &prefs,
            &Affiliations::default(),
            &[],
            email_for,
        );
        assert_eq!(people.len(), 2);
        let jamie = people.iter().find(|p| p.name == "Jamie Lee").unwrap();
        let pat = people.iter().find(|p| p.name == "Pat Kim").unwrap();
        assert_eq!(jamie.side, None);
        assert_eq!(pat.side, Some(Side::OurTeam));
        assert!(pat.manual_side);
    }

    #[test]
    fn conflicting_saved_sides_stay_undecided_even_with_matching_team_domain() {
        let mut input = meetings();
        input[0] = meeting_with_people(&input[0], "conflict-domain", &["Avery Reed"]);
        let evidence = Affiliations::identity(&Config::default());
        let team = |id: &str| Team {
            id: id.into(),
            name: id.into(),
            members: vec!["Avery Reed".into()],
            aliases: BTreeMap::from([
                ("Avery R".into(), "Avery Reed".into()),
                ("A. Reed".into(), "Avery Reed".into()),
            ]),
        };
        let teams = Teams {
            teams: vec![team("design"), team("research")],
        };
        let mut prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..UiPrefs::default()
        };
        prefs.people_sides.insert(key("Avery R"), Side::OurTeam);
        prefs.people_sides.insert(key("A. Reed"), Side::External);
        let team_domains = vec!["northwind.example".to_owned()];

        let people = roster_with_domains(
            &input,
            &teams,
            &[],
            &prefs,
            &evidence,
            &team_domains,
            |_| vec!["avery@northwind.example".to_owned()],
        );
        assert_eq!(people[0].side, None);
        assert_eq!(
            people[0].suggestion,
            Some(SuggestionEvidence::ConflictingSides)
        );
        assert!(people[0].suggested);
        assert!(!people[0].manual_side);
    }

    #[test]
    fn classify_emails_handles_team_personal_mixed_and_saved_override() {
        let domains = vec!["northwind.example".to_owned()];
        assert_eq!(
            classify_emails_for_team_domains(&["a@NORTHWIND.EXAMPLE".into()], &domains),
            DomainMatch::Team
        );
        assert_eq!(
            classify_emails_for_team_domains(
                &["a@northwind.example".into(), "a@gmail.com".into()],
                &domains
            ),
            DomainMatch::Team
        );
        assert_eq!(
            classify_emails_for_team_domains(&["a@gmail.com".into()], &domains),
            DomainMatch::None
        );
        assert_eq!(
            classify_emails_for_team_domains(
                &["a@northwind.example".into(), "a@vendor.example".into()],
                &domains
            ),
            DomainMatch::Mixed
        );

        let base = meetings().remove(0);
        let meeting = meeting_with_people(&base, "mixed-1", &["Mixed Person", "Saved Person"]);
        let mut prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..UiPrefs::default()
        };
        prefs
            .people_sides
            .insert(key("Saved Person"), Side::External);
        let emails_for = |name: &str| match name {
            "Mixed Person" | "Saved Person" => vec![
                "p@northwind.example".to_owned(),
                "p@vendor.example".to_owned(),
            ],
            _ => Vec::new(),
        };
        let people = roster_with_domains(
            &[meeting],
            &Teams::default(),
            &[],
            &prefs,
            &Affiliations::default(),
            &domains,
            emails_for,
        );
        let mixed = people.iter().find(|p| p.name == "Mixed Person").unwrap();
        assert_eq!(mixed.side, None);
        assert_eq!(mixed.suggestion, Some(SuggestionEvidence::MixedDomains));
        assert!(mixed.suggested);

        let saved = people.iter().find(|p| p.name == "Saved Person").unwrap();
        assert_eq!(saved.side, Some(Side::External));
        assert_eq!(saved.suggestion, None);
        assert!(!saved.suggested);
    }

    #[test]
    fn roster_with_domains_looks_up_emails_once_per_person_and_skips_when_empty() {
        let base = meetings().remove(0);
        let m1 = meeting_with_people(&base, "perf-1", &["Jamie Lee"]);
        let m2 = meeting_with_people(&base, "perf-2", &["Jamie Lee"]);
        let m3 = meeting_with_people(&base, "perf-3", &["Jamie Lee"]);
        let prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..UiPrefs::default()
        };
        let all = [m1, m2, m3];

        let mut empty_calls = 0usize;
        let _ = roster_with_domains(
            &all,
            &Teams::default(),
            &[],
            &prefs,
            &Affiliations::default(),
            &[],
            |_| {
                empty_calls += 1;
                Vec::new()
            },
        );
        assert_eq!(empty_calls, 0);

        let domains = vec!["NORTHWIND.EXAMPLE".to_owned()];
        let mut domain_calls = 0usize;
        let people = roster_with_domains(
            &all,
            &Teams::default(),
            &[],
            &prefs,
            &Affiliations::default(),
            &domains,
            |_| {
                domain_calls += 1;
                vec!["jamie@northwind.example".to_owned()]
            },
        );
        assert_eq!(domain_calls, 1);
        assert_eq!(people[0].meetings, 3);
        assert_eq!(people[0].side, Some(Side::OurTeam));
    }

    #[test]
    fn no_team_named_team_classifies_members_and_aliases_as_our_team() {
        let teams = Teams {
            teams: vec![Team {
                id: "t-no-team".into(),
                name: "No team".into(),
                members: vec!["Ellis Vale".into(), "Morgan Reed".into()],
                aliases: BTreeMap::from([("E. Vale".into(), "Ellis Vale".into())]),
            }],
        };
        let expected_team = Some(RosterTeam {
            id: "t-no-team".into(),
            name: "No team".into(),
        });
        let base = meetings().remove(0);
        let meeting = meeting_with_people(
            &base,
            "no-team-1",
            &["Ellis Vale", "E. Vale", "Morgan Reed", "Outside Guest"],
        );
        let mut prefs = UiPrefs {
            people_existing_meetings: Some(BTreeSet::new()),
            people_since_ms: Some(0),
            ..UiPrefs::default()
        };
        prefs
            .people_sides
            .insert(key("Morgan Reed"), Side::External);
        let affiliations = Affiliations::default();

        assert_eq!(
            affiliations.side("Ellis Vale", &teams, &prefs),
            Some(Side::OurTeam)
        );
        assert_eq!(
            affiliations.side("E. Vale", &teams, &prefs),
            Some(Side::OurTeam)
        );
        assert_eq!(affiliations.side("Outside Guest", &teams, &prefs), None);
        assert_eq!(
            affiliations.side("Morgan Reed", &teams, &prefs),
            Some(Side::External)
        );

        let people =
            roster_with_domains(&[meeting], &teams, &[], &prefs, &affiliations, &[], |_| {
                Vec::new()
            });
        let ellis = people.iter().find(|p| p.name == "Ellis Vale").unwrap();
        assert_eq!(ellis.side, Some(Side::OurTeam));
        assert_eq!(ellis.team, expected_team);
        assert!(!ellis.manual_side);

        let morgan = people.iter().find(|p| p.name == "Morgan Reed").unwrap();
        assert_eq!(morgan.side, Some(Side::External));
        assert_eq!(morgan.team, expected_team);
        assert!(morgan.manual_side);

        let guest = people.iter().find(|p| p.name == "Outside Guest").unwrap();
        assert_eq!(guest.side, None);
        assert_eq!(guest.team, None);
        assert!(!guest.manual_side);

        let alias_only = meeting_with_people(&base, "no-team-2", &["E. Vale"]);
        let alias_people = roster_with_domains(
            &[alias_only],
            &teams,
            &[],
            &prefs,
            &affiliations,
            &[],
            |_| Vec::new(),
        );
        assert_eq!(alias_people.len(), 1);
        assert_eq!(alias_people[0].name, "Ellis Vale");
        assert_eq!(alias_people[0].side, Some(Side::OurTeam));
        assert_eq!(alias_people[0].team, expected_team);
    }
}
