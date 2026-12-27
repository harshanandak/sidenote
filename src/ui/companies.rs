//! Companies reuse the Settings rows and the existing scoped Ask composer.
use super::{
    State, ask, cards, icons,
    kit::{
        button::{ButtonVariant, button as kit_button},
        tabs::{tab as kit_tab, tabs_row},
        tokens::{Elevation, Radius, Size, Space},
    },
    list::flat,
    people, roles,
    theme::Palette,
    widgets::{
        ButtonDisabled, COLUMN, SIDE_GUTTER, hairline, page_shell, pressable, screen_header,
        state::{empty_state, error_state, loading_state},
    },
};
use crate::ui::kit::line_input::{LineInput, line_break};
use rune::{El, TextEdit, Tx, col, row};
use rune_kit::{Kit, TextArea, TextInput};
use sidenote::core::{
    self,
    companies::{Companies, Company, LinkIntent},
    orgs::{
        COMPANY_CHANGED, OrgKind, OrgOp, OrgOpKind, Organization, OrgsSnapshot, normalize_domain,
    },
};
use std::{io, path::Path};

/// Person links still live in the legacy catalog; everything else about a company is an org.
pub enum Edit {
    Link {
        person: String,
        company: LinkIntent,
        email: Option<String>,
    },
}
impl Edit {
    pub fn run(self, root: &Path) -> std::io::Result<Companies> {
        let Self::Link {
            person,
            company,
            email,
        } = self;
        Companies::link(root, &person, company, email)
    }
}

#[derive(Clone, Default, PartialEq)]
struct FormText {
    name: String,
    domains: String,
    instructions: String,
    notes: String,
    aliases: String,
    kind: OrgKind,
}

/// Unsaved text of a company form whose page was left.
struct KeptForm {
    typed: FormText,
    opened_with: FormText,
    saved_aliases: Option<(String, Vec<String>)>,
}

#[derive(Default)]
pub struct CompanyUi {
    pub expanded_decisions: std::collections::BTreeSet<String>,
    pub open: bool,
    pub selected: Option<String>,
    pub tab: usize,
    pub data: Companies,
    pub notice: Option<String>,
    read_error: bool,
    reading: bool,
    read_requested_seq: u64,
    org_move_due: bool,
    loaded_complete: bool,
    pub(super) org_read_error: bool,
    pending_open: Option<String>,
    /// The form being saved: a company id, or `None` for Add company.
    saving_org: Option<Option<String>>,
    needs_migration: bool,
    migrating: bool,
    org_migration_complete: bool,
    new_company_id: Option<String>,
    pub editing: bool,
    edit_org: Option<String>,
    pub name: TextEdit,
    pub domains: TextEdit,
    pub domain_error: Option<String>,
    pub instructions: TextEdit,
    pub kind: OrgKind,
    pub notes: TextEdit,
    pub aliases: TextEdit,
    saved_aliases: Option<(String, Vec<String>)>,
    opened_with: FormText,
    /// By company id, with `None` for Add company. Never holds the form that is open.
    kept_forms: std::collections::BTreeMap<Option<String>, KeptForm>,
    /// The form the app asks about before it closes or installs, by the same id.
    pub(super) asking: Option<Option<String>>,
    pub merging: bool,
    pub merge_into: Option<String>,
    pub person: Option<String>,
    pub person_company: Option<String>,
    link_intent: LinkIntent,
    pub email: TextEdit,
    /// The email the person editor opened with, so an unchanged inherited email is not written back.
    opened_email: String,
}
impl CompanyUi {
    pub fn load(root: &Path) -> Self {
        let mut ui = Self {
            needs_migration: true,
            ..Default::default()
        };
        ui.reload(root);
        ui
    }

    fn form_text(&self) -> FormText {
        FormText {
            name: self.name.text.clone(),
            domains: self.domains.text.clone(),
            instructions: self.instructions.text.clone(),
            notes: self.notes.text.clone(),
            aliases: self.aliases.text.clone(),
            kind: self.kind.clone(),
        }
    }

    fn form_edited(&self) -> bool {
        self.editing && self.form_text() != self.opened_with
    }

    fn archived_draft_open(&self) -> bool {
        self.selected.is_none() && self.edit_org.is_some() && self.form_edited()
    }

    fn show_form(&mut self, form: FormText) {
        self.name = TextEdit::new(form.name);
        self.domains = TextEdit::new(form.domains);
        self.instructions = TextEdit::new(form.instructions);
        self.notes = TextEdit::new(form.notes);
        self.aliases = TextEdit::new(form.aliases);
        self.kind = form.kind;
        self.pending_open = None;
        self.domain_error = None;
        self.editing = true;
        self.merging = false;
    }

    pub(super) fn close_page(&mut self) {
        self.keep_form();
        self.open = false;
    }

    /// Closes the form, keeping what was typed in it for its own company.
    fn keep_form(&mut self) {
        if !std::mem::take(&mut self.editing) {
            return;
        }
        let typed = self.form_text();
        if typed != self.opened_with {
            self.kept_forms.insert(
                self.edit_org.clone(),
                KeptForm {
                    typed,
                    opened_with: std::mem::take(&mut self.opened_with),
                    saved_aliases: self.saved_aliases.take(),
                },
            );
        }
    }

    /// Reopens the form kept for the company on screen, or for Add company on the list.
    fn restore_form(&mut self) -> bool {
        let Some(kept) = self.kept_forms.remove(&self.selected) else {
            return false;
        };
        self.edit_org = self.selected.clone();
        self.opened_with = kept.opened_with;
        self.saved_aliases = kept.saved_aliases;
        self.show_form(kept.typed);
        true
    }

    fn reload(&mut self, root: &Path) {
        let result = if self.needs_migration {
            Companies::migrate(root)
        } else {
            Companies::load(root)
        };
        self.apply_catalog_read(result.ok());
    }

    pub(super) fn begin_catalog_read(&mut self) -> bool {
        if self.reading {
            return false;
        }
        self.reading = true;
        self.read_requested_seq = core::orgs::next_read_seq();
        self.org_move_due = true;
        true
    }

    pub(super) fn finish_catalog_read(&mut self) -> bool {
        std::mem::take(&mut self.reading)
    }

    pub(super) fn complete_catalog_read(&mut self) -> bool {
        if self.read_error {
            return false;
        }
        std::mem::take(&mut self.org_move_due)
    }

    pub(super) fn apply_catalog_read(&mut self, data: Option<Companies>) -> bool {
        let degraded = data.as_ref().is_some_and(|data| data.degraded);
        let migrated = data.as_ref().is_some_and(|data| data.catalog.migrated);
        let failed = data.is_none() || degraded || (self.needs_migration && !migrated);
        let mut changed = self.reading || self.read_error != failed;
        self.reading = false;
        self.read_error = failed;
        if let Some(data) = data {
            if !degraded {
                self.needs_migration &= !migrated;
                self.loaded_complete = true;
                changed |= self.data != data;
                self.data = data;
            } else if !self.loaded_complete {
                changed |= self.data != data;
                self.data = data;
            }
        }
        changed
    }
}

fn validate_org(org: &Organization) -> Result<(), &'static str> {
    if org.name.trim().is_empty() {
        return Err("Enter an organization name");
    }
    if org.notes.len() > 32 * 1024 || org.instructions.len() > 32 * 1024 {
        return Err("Text limit is 32 KiB");
    }
    Ok(())
}
fn legacy_company_org_id(c: &Company) -> String {
    if !c.id.is_empty() && !c.id.contains(':') {
        c.id.clone()
    } else {
        let hex = blake3::hash(core::people::key(&c.name).as_bytes()).to_hex();
        format!("org-{}", &hex.as_str()[..16])
    }
}
fn legacy_org(c: &Company) -> Option<Organization> {
    let mut notes = c.notes.clone().unwrap_or_default();
    while notes.len() > 32 * 1024 {
        notes.pop();
    }
    let org = Organization {
        name: c.name.clone(),
        domains: c
            .domain
            .as_deref()
            .and_then(|d| normalize_domain(d).ok())
            .into_iter()
            .collect(),
        aliases: c.aliases.clone(),
        notes,
        ..Default::default()
    };
    (!org.name.trim().is_empty()).then_some(org)
}
fn legacy_migration_pending(
    orgs: &OrgsSnapshot,
    companies: &Companies,
    migration_complete: bool,
) -> bool {
    (!migration_complete && !companies.catalog.records.is_empty())
        || companies
            .catalog
            .records
            .values()
            .any(|c| !orgs.orgs.contains_key(&legacy_company_org_id(c)) && legacy_org(c).is_some())
}
fn migrate_legacy_org_entries(ts: &core::TaskStore) -> io::Result<()> {
    let report = ts.migrate_legacy_orgs()?;
    if report.returning_legacy_companies.is_empty() {
        return Ok(());
    }
    let companies = Companies::load(&ts.root)?;
    for legacy_id in report.returning_legacy_companies {
        let Some(company) = companies.catalog.records.get(&legacy_id) else {
            continue;
        };
        let Some(org) = legacy_org(company) else {
            continue;
        };
        ts.update_org(&legacy_company_org_id(company), move |o| {
            if o.name.is_empty() {
                *o = org;
            }
        })?;
    }
    Ok(())
}
fn new_company_id() -> String {
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("org-{time:x}-{:x}-{serial:x}", std::process::id())
}

/// Live organizations: not merged away, not archived, newest name order.
pub(super) fn live_orgs(orgs: &OrgsSnapshot) -> Vec<(&str, &Organization)> {
    let mut out: Vec<_> = orgs
        .orgs
        .iter()
        .filter(|(id, r)| !r.data.archived && orgs.resolve_org_id(id).0 == **id)
        .map(|(id, r)| (id.as_str(), &r.data))
        .collect();
    out.sort_by_key(|(_, o)| o.name.to_lowercase());
    out
}
fn is_company_suffix(part: &str) -> bool {
    let trimmed = part.trim();
    if trimmed.is_empty()
        || !trimmed.chars().all(|ch| {
            ch.is_ascii_alphabetic() || matches!(ch, '.' | '&' | '/') || ch.is_ascii_whitespace()
        })
    {
        return false;
    }
    let normalized = trimmed
        .split_whitespace()
        .map(|word| word.replace('.', "").to_ascii_lowercase())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    matches!(
        normalized.as_str(),
        "inc"
            | "incorporated"
            | "llc"
            | "llp"
            | "lp"
            | "ltd"
            | "limited"
            | "ltda"
            | "corp"
            | "corporation"
            | "co"
            | "& co"
            | "company"
            | "plc"
            | "pllc"
            | "pc"
            | "gmbh"
            | "gmbh & co kg"
            | "ag"
            | "kg"
            | "ug"
            | "se"
            | "sa"
            | "sau"
            | "sas"
            | "sasu"
            | "sarl"
            | "sl"
            | "slu"
            | "sa de cv"
            | "s de rl"
            | "s de rl de cv"
            | "srl de cv"
            | "srl"
            | "spa"
            | "sp z oo"
            | "sp zoo"
            | "sro"
            | "as"
            | "a/s"
            | "bv"
            | "nv"
            | "ab"
            | "oy"
            | "oyj"
            | "aps"
            | "kk"
            | "pvt"
            | "pty"
            | "pte"
            | "bhd"
            | "pvt ltd"
            | "pvtltd"
            | "pvt limited"
            | "private ltd"
            | "private limited"
            | "pte ltd"
            | "pteltd"
            | "pty ltd"
            | "ptyltd"
            | "pty limited"
            | "co ltd"
            | "coltd"
            | "sdn bhd"
            | "pt"
            | "cv"
            | "ooo"
            | "oao"
            | "zao"
            | "pao"
            | "too"
            | "uab"
    )
}

/// Older forms left stray "Inc." entries even when the name omitted the ending.
/// Other legal forms must occur in the owner's name. A matching word alone would
/// also exempt genuine aliases such as "I.B.M." on "IBM India".
fn bare_legal_form(name: &str, alias: &str) -> bool {
    if !is_company_suffix(alias) {
        return false;
    }
    let words = |text: &str| {
        text.replace('.', "")
            .to_lowercase()
            .split(|c: char| c.is_whitespace() || ",;:()[]-".contains(c))
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let form = words(alias);
    form == ["inc"] || !form.is_empty() && words(name).windows(form.len()).any(|run| run == form)
}

fn parse_aliases(text: &str) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    text.split(line_break)
        .map(str::trim)
        .filter(|line| !line.is_empty() && seen.insert(*line))
        .map(str::to_owned)
        .collect()
}

impl CompanyUi {
    /// The alias line holding the caret, when it is new and has a comma to split at.
    fn splittable_alias_line(&self) -> Option<std::ops::Range<usize>> {
        let text = &self.aliases.text;
        let (first, last) = self.aliases.range();
        let backward = self.aliases.focus < self.aliases.anchor;
        let at = if backward { first } else { last };
        let start = at - text[..at].rsplit(line_break).next().map_or(0, str::len);
        let end = text[at..].find(line_break).map_or(text.len(), |i| at + i);
        let line = text[start..end].trim();
        let stored = self
            .saved_aliases
            .as_ref()
            .is_some_and(|(_, stored)| stored.iter().any(|alias| alias.trim() == line));
        (line.contains(',') && !stored).then_some(start..end)
    }

    fn split_alias_line(&mut self) {
        let Some(line) = self.splittable_alias_line() else {
            return;
        };
        let pieces = self.aliases.text[line.clone()]
            .split(',')
            .map(str::trim)
            .filter(|piece| !piece.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        self.aliases.set_selection(line.start, line.end);
        self.aliases.paste(&pieces);
    }
}

fn org_name_collision(
    orgs: &OrgsSnapshot,
    current: Option<&str>,
    org: &Organization,
) -> Option<(String, String)> {
    let mut proposed = std::collections::BTreeMap::new();
    for name in std::iter::once(&org.name).chain(&org.aliases) {
        let key = core::people::key(name);
        if !key.is_empty() {
            proposed
                .entry(key)
                .or_insert_with(|| name.trim().to_string());
        }
    }
    let current = current.map(|id| orgs.resolve_org_id(id).0);
    for (id, own) in &orgs.orgs {
        let canon = orgs.resolve_org_id(id).0;
        if current.as_deref() == Some(canon.as_str()) {
            continue;
        }
        let Some(owner) = orgs.orgs.get(&canon) else {
            continue;
        };
        let aliases = own
            .data
            .aliases
            .iter()
            .filter(|alias| !bare_legal_form(&own.data.name, alias));
        for name in std::iter::once(&own.data.name).chain(aliases) {
            if let Some(clash) = proposed.get(&core::people::key(name)) {
                return Some((clash.clone(), owner.data.name.clone()));
            }
        }
    }
    None
}
/// Notes from the surviving org first, then every merged-in org that still has notes.
pub(super) fn merged_org_notes<'a>(
    orgs: &'a OrgsSnapshot,
    id: &str,
) -> Vec<(&'a str, &'a str, bool)> {
    let canon = orgs.resolve_org_id(id).0;
    let survivor = orgs.orgs.get(&canon).into_iter().map(|r| (true, r));
    let merged = orgs
        .orgs
        .iter()
        .filter(|(k, _)| {
            let key = k.as_str();
            key != canon && orgs.resolve_org_id(key).0 == canon
        })
        .map(|(_, r)| (false, r));
    survivor
        .chain(merged)
        .filter_map(|(survivor, r)| {
            (!r.data.notes.is_empty()).then_some((
                r.data.name.as_str(),
                r.data.notes.as_str(),
                survivor,
            ))
        })
        .collect()
}
/// The newest merge that can still be undone, bound to its op id.
fn latest_merge<'a>(orgs: &'a OrgsSnapshot, device: &str) -> Option<(&'a str, &'a OrgOp)> {
    orgs.ops
        .iter()
        .filter(|(id, r)| {
            r.data.device_id == device
                && r.data.kind == OrgOpKind::MergeOrg
                && r.data.undone_at.is_none()
                && orgs
                    .merges
                    .get(&r.data.from_org_id)
                    .is_some_and(|m| m.data.active && m.data.op_id == **id)
        })
        .max_by(|a, b| a.1.data.created_at.cmp(&b.1.data.created_at))
        .map(|(id, r)| (id.as_str(), &r.data))
}
fn email_domain(email: &str) -> Option<String> {
    normalize_domain(email.trim().rsplit_once('@')?.1).ok()
}

struct ResolvedCompany {
    raw: String,
    resolved: String,
}

impl PartialEq for ResolvedCompany {
    fn eq(&self, other: &Self) -> bool {
        self.resolved == other.resolved
    }
}

fn company_link_entry(
    s: &State,
    name: &str,
) -> core::people::ResolvedName<Option<ResolvedCompany>> {
    s.people
        .affiliations
        .resolve_by_name_state(name, &s.tasks.teams, |k| {
            let link = s.companies.data.catalog.people.get(k)?;
            (link.explicitly_unlinked || link.company_id.is_some()).then(|| {
                link.company_id
                    .as_deref()
                    .filter(|_| !link.explicitly_unlinked)
                    .map(|id| ResolvedCompany {
                        raw: id.to_owned(),
                        resolved: s.orgs.resolve_org_id(id).0,
                    })
            })
        })
}

/// Resolves a person's explicit company link across canonical and agreeing alias entries.
pub(super) fn company_link(s: &State, name: &str) -> core::people::ResolvedName<Option<String>> {
    match company_link_entry(s, name) {
        core::people::ResolvedName::Unset => core::people::ResolvedName::Unset,
        core::people::ResolvedName::Conflict => core::people::ResolvedName::Conflict,
        core::people::ResolvedName::Value(id) => {
            core::people::ResolvedName::Value(id.map(|link| link.resolved))
        }
    }
}

/// Resolves a person's raw company id across canonical and agreeing alias entries.
pub(super) fn company_link_raw(
    s: &State,
    name: &str,
) -> core::people::ResolvedName<Option<String>> {
    match company_link_entry(s, name) {
        core::people::ResolvedName::Unset => core::people::ResolvedName::Unset,
        core::people::ResolvedName::Conflict => core::people::ResolvedName::Conflict,
        core::people::ResolvedName::Value(id) => {
            core::people::ResolvedName::Value(id.map(|link| link.raw))
        }
    }
}

/// Resolves a person's saved email; a canonical record wins even when empty, else agreeing non-empty aliases.
pub(super) fn person_email(s: &State, name: &str) -> Option<String> {
    let canonical = core::people::key(&s.people.affiliations.owner_name(name, &s.tasks.teams));
    s.people
        .affiliations
        .resolve_by_name(name, &s.tasks.teams, |k| {
            let link = s.companies.data.catalog.people.get(k)?;
            let email = link
                .email
                .as_deref()
                .map(str::trim)
                .filter(|email| !email.is_empty())
                .map(str::to_owned);
            (k == canonical || email.is_some()).then_some(email)
        })
        .flatten()
}

/// Collects every non-empty saved email across a person's canonical record and aliases.
pub(super) fn person_emails(s: &State, name: &str) -> Vec<String> {
    let canonical = s.people.affiliations.owner_name(name, &s.tasks.teams);
    let mut seen = std::collections::BTreeSet::new();
    let mut emails = Vec::new();
    for candidate in std::iter::once(canonical.clone()).chain(
        s.people
            .affiliations
            .aliases_for(&canonical, &s.tasks.teams),
    ) {
        let k = core::people::key(&candidate);
        let Some(email) = s
            .companies
            .data
            .catalog
            .people
            .get(&k)
            .and_then(|link| link.email.as_deref())
            .map(str::trim)
            .filter(|email| !email.is_empty())
        else {
            continue;
        };
        if seen.insert(email.to_ascii_lowercase()) {
            emails.push(email.to_owned());
        }
    }
    emails
}

/// A catalog holding only this org and the person links that belong to it.
fn org_view(s: &State, id: &str) -> (String, Companies) {
    let canon = s.orgs.resolve_org_id(id).0;
    let domains = s.orgs.effective_domains(&canon);
    let mut view = Companies::default();
    view.catalog.records.insert(
        canon.clone(),
        Company {
            id: canon.clone(),
            ..Default::default()
        },
    );
    for (person, link) in &s.companies.data.catalog.people {
        let email = person_email(s, person);
        let belongs = match company_link(s, person) {
            core::people::ResolvedName::Value(Some(org)) => org == canon,
            core::people::ResolvedName::Value(None) | core::people::ResolvedName::Conflict => false,
            core::people::ResolvedName::Unset
                if link.company_id.is_some() || link.explicitly_unlinked =>
            {
                false
            }
            core::people::ResolvedName::Unset => email
                .as_deref()
                .and_then(email_domain)
                .is_some_and(|host| domains.contains(&host)),
        };
        if belongs {
            let link = core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: Some(canon.clone()),
                email,
            };
            view.catalog.people.insert(person.clone(), link);
        }
    }
    (canon, view)
}
/// People, meetings and decisions for an org, matching explicit person links (followed through
/// merge redirects) and the email domains of every domain the org owns.
pub(super) fn org_query<'a>(
    s: &State,
    id: &str,
    meetings: &'a [core::Meeting],
    tasks: &'a [core::TaskItem],
) -> core::companies::CompanyData<'a> {
    let (canon, view) = org_view(s, id);
    let roster = super::people::roster_for(s, meetings, tasks);
    core::companies::query_with_roster(
        &canon,
        &view,
        meetings,
        &s.tasks.teams,
        tasks,
        &s.people.affiliations,
        roster,
    )
}

impl State {
    fn reload_orgs(&mut self) {
        match OrgsSnapshot::load(&self.store.root) {
            Ok(orgs) => {
                self.orgs = orgs;
                self.resolve_selected_org();
                self.companies.org_read_error = false;
            }
            Err(_) => self.companies.org_read_error = true,
        }
    }
    pub(super) fn company_read_status(&self) -> Option<&'static str> {
        if self.companies.read_error || self.companies.org_read_error {
            Some("Could not read companies.")
        } else if self.companies.reading || self.orgs_unread() || self.companies.migrating {
            Some("Reading companies...")
        } else {
            None
        }
    }
    pub(super) fn load_missing_orgs(&mut self) {
        if !self.companies.read_error && self.orgs.orgs.is_empty() {
            self.reload_orgs();
        }
    }
    pub fn open_company(&mut self, id: Option<String>) {
        if !self.config.features.people || self.companies.archived_draft_open() {
            return;
        }
        self.go_home();
        if self.scan_tx.is_some() {
            self.retry_company_read();
            self.show_company(id);
            return;
        }
        self.companies.reload(&self.store.root);
        self.load_missing_orgs();
        self.migrate_orgs();
        self.show_company(id);
    }
    fn retry_company_read(&mut self) {
        let Some(handle) = &self.scan_tx else {
            return;
        };
        if !self.companies.begin_catalog_read() {
            return;
        }
        handle.request_company_read(self.refresh_options(), self.companies.needs_migration);
    }

    pub(super) fn finish_company_read(&mut self) {
        self.companies.migrating = false;
        self.migrate_orgs();
    }

    pub(super) fn reconcile_open_company(&mut self) {
        if !self.companies.open {
            self.companies.pending_open = None;
            return;
        }
        if self.companies.editing {
            self.companies.pending_open = None;
        } else if let Some(id) = self.companies.pending_open.clone() {
            let resolved = self.orgs.resolve_org_id(&id).0;
            if self.orgs.orgs.contains_key(&resolved) {
                self.companies.pending_open = None;
                self.show_company(Some(id));
                return;
            }
            if !self.companies.reading
                && !self.companies.migrating
                && self.orgs.read_seq >= self.companies.read_requested_seq
            {
                self.companies.pending_open = None;
            }
        }
        if let Some(id) = &self.companies.selected
            && self.orgs.problems.is_empty()
            && !self.orgs.orgs.contains_key(&self.orgs.resolve_org_id(id).0)
        {
            self.show_company(None);
        }
    }
    /// Legacy companies with no organizations yet are moved over once, off the UI thread.
    fn migrate_orgs(&mut self) {
        let pending = legacy_migration_pending(
            &self.orgs,
            &self.companies.data,
            self.companies.org_migration_complete,
        );
        if pending && !self.companies.migrating && !self.edit_busy && !self.companies.read_error {
            self.companies.migrating = true;
            self.org_job(migrate_legacy_org_entries);
        }
    }
    fn org_job(
        &mut self,
        run: impl FnOnce(&core::TaskStore) -> std::io::Result<()> + Send + 'static,
    ) {
        if self.config.features.people && !self.companies.read_error {
            self.publish_edit(super::edit_worker::Job::Org {
                store: core::TaskStore::new(self.store.root.clone()),
                run: Box::new(run),
            });
        }
    }
    pub(super) fn org_saved(&mut self) {
        let migrated = self.companies.migrating;
        let c = &mut self.companies;
        c.org_migration_complete |= migrated;
        (c.migrating, c.merging, c.notice) = (false, false, None);
        c.org_read_error = false;
        c.kept_forms.retain(|form, _| {
            form.as_deref()
                .is_none_or(|id| self.orgs.resolve_org_id(id).0 == id)
        });
        if let Some(saved) = c.saving_org.take() {
            c.kept_forms.remove(&saved);
            if c.edit_org == saved {
                c.editing = false;
                c.edit_org = None;
                c.saved_aliases = None;
            }
        }
        if let Some(id) = c.selected.as_mut() {
            *id = self.orgs.resolve_org_id(id).0;
        }
        if let Some(id) = c.pending_open.take()
            && c.open
            && !c.editing
        {
            self.show_company(Some(id));
        }
        self.request_refresh();
    }
    pub(super) fn org_failed(&mut self, error: &str) {
        self.companies.saving_org = None;
        self.companies.migrating = false;
        if self.companies.open {
            self.companies.notice = Some(error.into());
        }
        self.request_refresh();
    }
    fn show_company(&mut self, id: Option<String>) {
        let from = self.question_owner();
        self.companies.keep_form();
        self.companies.open = true;
        // A company removed since it was opened falls back to the list, not its old Ask thread.
        let resolved = id.as_deref().map(|id| self.orgs.resolve_org_id(id).0);
        self.companies.pending_open = id.filter(|_| {
            (self.companies.reading || self.companies.migrating)
                && resolved
                    .as_ref()
                    .is_some_and(|id| !self.orgs.orgs.contains_key(id))
        });
        self.companies.selected =
            resolved.filter(|id| self.orgs.orgs.get(id).is_some_and(|r| !r.data.archived));
        self.companies.tab = 0;
        self.companies.expanded_decisions.clear();
        self.companies.merging = false;
        self.companies.merge_into = None;
        if self.companies.pending_open.is_none() {
            self.companies.restore_form();
        }
        self.switch_question_draft(from, self.question_owner());
        self.reload_saved();
        self.nav_done();
    }
    pub(super) fn resolve_selected_org(&mut self) {
        let Some(selected) = self.companies.selected.as_deref() else {
            return;
        };
        let id = self.orgs.resolve_org_id(selected).0;
        let Some(org) = self.orgs.orgs.get(&id) else {
            return;
        };
        if !org.data.archived && id == selected {
            return;
        }
        let from = self.question_owner();
        self.companies.selected = (!org.data.archived).then_some(id);
        if self.companies.selected.is_none() {
            self.companies.merging = false;
            self.companies.merge_into = None;
            if self.companies.form_edited() {
                self.companies.notice = Some("This company was archived while you were editing. Copy your changes before closing the editor.".into());
            } else {
                self.companies.editing = false;
            }
        }
        self.switch_question_draft(from, self.question_owner());
    }
    pub fn edit_company(&mut self) {
        self.resolve_selected_org();
        let id = self.companies.selected.clone();
        let org = id
            .as_ref()
            .and_then(|id| self.orgs.orgs.get(id))
            .map(|r| r.data.clone())
            .unwrap_or_default();
        let c = &mut self.companies;
        let aliases_text = org.aliases.join("\n");
        c.edit_org = id;
        c.saved_aliases = Some((aliases_text.clone(), org.aliases));
        c.opened_with = FormText {
            name: org.name,
            domains: org.domains.join(", "),
            instructions: org.instructions,
            notes: org.notes,
            aliases: aliases_text,
            kind: org.kind,
        };
        c.show_form(c.opened_with.clone());
    }
    /// True when the company on screen already has unsaved text, which is then shown.
    fn resume_company_form(&mut self) -> bool {
        self.resolve_selected_org();
        let c = &mut self.companies;
        c.form_edited() || c.restore_form()
    }
    /// The unsaved form to ask about before closing: the one on screen, else one kept for a
    /// company that can still be opened. Leaves out a form that is being saved.
    pub(super) fn unsaved_company_form(&self) -> Option<Option<String>> {
        let c = &self.companies;
        let saving = c.saving_org.as_ref().filter(|_| self.edit_busy);
        let kept = c.kept_forms.keys().filter(|form| {
            form.as_deref().is_none_or(|id| {
                self.orgs.resolve_org_id(id).0 == id
                    && self.orgs.orgs.get(id).is_some_and(|r| !r.data.archived)
            })
        });
        c.form_edited()
            .then_some(&c.edit_org)
            .into_iter()
            .chain(kept)
            .find(|form| saving != Some(*form))
            .cloned()
    }
    /// Shows unsaved company text and asks about it before the app closes. Also false while a
    /// company is being saved.
    pub(super) fn company_close(&mut self) -> bool {
        let Some(form) = self.unsaved_company_form() else {
            return !self.edit_busy || self.companies.saving_org.is_none();
        };
        let shown = self.page() == super::nav::Page::Companies
            && self.companies.form_edited()
            && self.companies.edit_org == form;
        if !shown && self.config.features.people {
            self.go_home();
            self.show_company(form.clone());
        }
        self.companies.asking = Some(form);
        false
    }
    pub(super) fn asking_about_company(&self) -> bool {
        self.companies.asking.is_some() && self.companies.asking == self.unsaved_company_form()
    }
    fn discard_company_form(&mut self, tx: &mut Tx) {
        let c = &mut self.companies;
        if let Some(form) = c.asking.take() {
            c.kept_forms.remove(&form);
            if c.edit_org == form {
                c.editing = false;
            }
        }
        self.resume_after_draft(tx);
    }
    fn press_more(&mut self) {
        if !self.resume_company_form() {
            self.edit_company();
        }
    }
    fn press_add_company(&mut self) {
        self.companies.selected = None;
        if !self.resume_company_form() {
            self.companies.new_company_id = None;
            self.edit_company();
        }
    }
    fn save_org(&mut self) {
        self.resolve_selected_org();
        if self.companies.edit_org != self.companies.selected {
            self.companies.notice = Some(COMPANY_CHANGED.into());
            return;
        }
        let typed = self.companies.domains.text.clone();
        let mut domains = Vec::new();
        for raw in typed.split([',', ';', ' ', '\n']).filter(|d| !d.is_empty()) {
            match normalize_domain(raw) {
                Ok(d) => domains.push(d),
                Err(_) => {
                    self.companies.domain_error = Some(invalid_domain_message(raw));
                    return;
                }
            }
        }
        let c = &self.companies;
        let (name, notes, kind) = (c.name.text.clone(), c.notes.text.clone(), c.kind.clone());
        let aliases = match &c.saved_aliases {
            Some((initial, saved)) if c.aliases.text == *initial => saved.clone(),
            _ => parse_aliases(&c.aliases.text),
        };
        let instructions = c.instructions.text.clone();
        let selected = c.selected.clone();
        let creating = selected.is_none();
        let new_id = creating.then(|| c.new_company_id.clone().unwrap_or_else(new_company_id));
        let org = Organization {
            name,
            domains,
            aliases,
            notes,
            instructions,
            kind,
            ..Default::default()
        };
        self.companies.domain_error = None;
        if let Err(error) = validate_org(&org) {
            self.companies.notice = Some(error.into());
            return;
        }
        let id = match selected {
            Some(id) => id,
            None => {
                let id = new_id.unwrap();
                self.companies.new_company_id = Some(id.clone());
                id
            }
        };
        let (form, was) = (self.companies.form_text(), &self.companies.opened_with);
        let [name, domains, aliases, notes, instructions, kind] = [
            form.name != was.name,
            form.domains != was.domains,
            form.aliases != was.aliases,
            form.notes != was.notes,
            form.instructions != was.instructions,
            form.kind != was.kind,
        ]
        .map(|changed| creating || changed);
        let current = (!creating).then_some(id.as_str());
        let mut will_be = current
            .and_then(|id| self.orgs.orgs.get(id))
            .map(|r| r.data.clone())
            .unwrap_or_default();
        if name {
            will_be.name = org.name.clone();
        }
        if aliases {
            will_be.aliases = org.aliases.clone();
        }
        if let Some((clash, other)) = org_name_collision(&self.orgs, current, &will_be) {
            let end = if other.ends_with('.') { "" } else { "." };
            self.companies.notice = Some(format!(
                "\"{clash}\" belongs to {other}{end} Merge them instead."
            ));
            return;
        }
        self.companies.saving_org = Some(self.companies.edit_org.clone());
        self.org_job(move |ts| {
            ts.update_org(&id, move |o| {
                if name {
                    o.name = org.name;
                }
                if domains {
                    o.domains = org.domains;
                }
                if aliases {
                    o.aliases = org.aliases;
                }
                if notes {
                    o.notes = org.notes;
                }
                if instructions {
                    o.instructions = org.instructions;
                }
                if kind {
                    o.kind = org.kind;
                }
            })
            .map(drop)
        });
    }
    pub fn company_edit(&mut self, edit: Edit) {
        if !self.config.features.people || self.companies.read_error {
            return;
        }
        self.publish_edit(super::edit_worker::Job::Company {
            root: self.store.root.clone(),
            edit,
        });
    }
    pub(super) fn company_edit_blocked(&self) -> bool {
        self.edit_busy || self.companies.read_error || self.companies.org_read_error
    }
    /// Duplicate names are checked against memory, so a save waits for the first organization read.
    fn org_save_blocked(&self) -> bool {
        self.company_edit_blocked() || self.orgs_unread()
    }
    fn orgs_unread(&self) -> bool {
        self.scan_tx.is_some() && self.orgs.read_seq == 0
    }
    pub fn edit_person_company(&mut self, person: &str) {
        if self.company_edit_blocked() {
            return;
        }
        self.companies.person = Some(person.into());
        self.companies.link_intent = LinkIntent::Keep;
        self.companies.person_company = match company_link_entry(self, person) {
            core::people::ResolvedName::Value(id) => id.map(|link| link.raw),
            core::people::ResolvedName::Unset | core::people::ResolvedName::Conflict => None,
        };
        self.companies.email = TextEdit::new(person_email(self, person).unwrap_or_default());
        self.companies.opened_email = self.companies.email.text.clone();
    }
}
/// Email to save for a person: an unchanged email keeps the person's own record exactly as it was.
fn person_email_to_save(s: &State, person: &str) -> Option<String> {
    let own = s
        .companies
        .data
        .catalog
        .people
        .get(&core::people::key(person))
        .and_then(|link| link.email.as_deref())
        .map(str::trim)
        .filter(|email| !email.is_empty());
    let typed = s.companies.email.text.trim();
    if typed == s.companies.opened_email.trim() {
        own.map(str::to_owned)
    } else {
        (!typed.is_empty()).then(|| typed.to_owned())
    }
}
pub(crate) fn invalid_domain_message(raw: &str) -> String {
    format!("\"{raw}\" is not a valid domain")
}

fn button(label: &str, key: &str, p: Palette) -> El {
    super::tasks::button(label, key, false, p)
}
fn native_field(input: El, focused: bool, p: Palette) -> El {
    input
        .w_full()
        .border(
            Elevation::RING_SPREAD,
            if focused { p.accent } else { p.field_line },
        )
        .radius(crate::ui::kit::tokens::corner(Radius::ROW))
        .fill(p.bg)
}

fn choice_chip(label: &str, key: String, selected: bool, disabled: bool, p: Palette) -> El {
    let mut chip = row()
        .h(Size::CHIP)
        .px(Space::X10)
        .gap(Space::X4)
        .items_center()
        .radius(Radius::CHIP)
        .fill(if selected { p.sel } else { p.chip })
        .hover(p.button_hover)
        .children(selected.then(|| icons::draw(&icons::CHECK, icons::INLINE, p.ink)))
        .child(if selected {
            roles::CONTROL.medium().line(label, p.ink)
        } else {
            roles::CONTROL.line(label, p.soft)
        });
    if selected {
        chip = chip.border(Elevation::RING_SPREAD, p.field_line);
    }
    pressable(chip)
        .key(key)
        .label(label)
        .role("radio")
        .checked(selected)
        .focus_ring(Space::X2, Space::X1, p.accent)
        .button_disabled(disabled)
}

fn kind_chips(s: &State, p: Palette) -> El {
    let mut chips = row().w_full().flex_wrap().gap(Space::X6);
    for (kind, label) in [
        (OrgKind::Customer, "Customer"),
        (OrgKind::Vendor, "Vendor"),
        (OrgKind::Partner, "Partner"),
        (OrgKind::OwnOrg, "Our company"),
        (OrgKind::Other, "Other"),
    ] {
        let pick = kind.clone();
        chips = chips.child(
            choice_chip(
                label,
                format!("company-kind-{label}"),
                s.companies.kind == kind,
                s.edit_busy,
                p,
            )
            .on_press(move |s: &mut State| s.companies.kind = pick.clone()),
        );
    }
    chips
}
/// Asks about unsaved company text before the app closes or installs an update.
pub(super) fn close_prompt(s: &State, p: Palette, layer: &mut Vec<El>) {
    if s.asking_about_company() {
        super::tasks::discard_prompt(
            ("company-close", "company-name"),
            State::discard_company_form,
            p,
            layer,
        );
    }
}
fn editor(s: &State, k: &Kit, p: Palette) -> El {
    cards::panel(p).key("company-editor").child(
        col()
            .read_only(s.updates.applying)
            .padding(Space::X16)
            .gap(Space::X10)
            .w_full()
            .child(roles::TITLE.bold().line(
                if s.companies.selected.is_some() {
                    "Edit company"
                } else {
                    "New company"
                },
                p.ink,
            ))
            .child(native_field(
                TextInput::new(&s.companies.name)
                    .plain()
                    .label("Company name")
                    .placeholder("Company name")
                    .on_line_edit(|s: &mut State| &mut s.companies.name)
                    .disabled(s.edit_busy)
                    .height(Size::ROW)
                    .build(k)
                    .key("company-name"),
                s.companies.name.focused,
                p,
            ))
            .child(roles::META.wrap("Domains, separated by commas", p.faint))
            .child(native_field(
                TextInput::new(&s.companies.domains)
                    .plain()
                    .label("Company domains")
                    .placeholder("example.com, example.co.uk")
                    .on_list_edit(|s: &mut State| &mut s.companies.domains)
                    .disabled(s.edit_busy)
                    .height(Size::ROW)
                    .build(k)
                    .key("company-domain"),
                s.companies.domains.focused,
                p,
            ))
            .children(
                s.companies
                    .domain_error
                    .as_deref()
                    .map(|e| roles::SMALL.wrap(e, p.warn).key("company-domain-error")),
            )
            .child(kind_chips(s, p))
            .child(native_field(
                TextInput::new(&s.companies.instructions)
                    .plain()
                    .label("Instructions (optional)")
                    .placeholder("How Ask should work with this company")
                    .on_line_edit(|s: &mut State| &mut s.companies.instructions)
                    .disabled(s.edit_busy)
                    .height(Size::ROW)
                    .build(k)
                    .key("company-instructions"),
                s.companies.instructions.focused,
                p,
            ))
            .child(native_field(
                TextInput::new(&s.companies.notes)
                    .plain()
                    .label("Notes (optional)")
                    .placeholder("Notes (optional)")
                    .on_line_edit(|s: &mut State| &mut s.companies.notes)
                    .disabled(s.edit_busy)
                    .height(Size::ROW)
                    .build(k)
                    .key("company-notes"),
                s.companies.notes.focused,
                p,
            ))
            .child(native_field(
                TextArea::new(&s.companies.aliases)
                    .plain()
                    .label("Company aliases")
                    .placeholder("Other names")
                    .auto_grow(2, 4)
                    .return_inserts_newline(true)
                    .on_edit(|s: &mut State| &mut s.companies.aliases)
                    .on_submit(|s: &mut State, _| {
                        if !s.org_save_blocked() && !s.updates.applying {
                            s.save_org();
                        }
                    })
                    .disabled(s.edit_busy)
                    .build(k)
                    .key("company-aliases"),
                s.companies.aliases.focused,
                p,
            ))
            .child(roles::META.wrap("One alias per line.", p.faint))
            .children(s.companies.splittable_alias_line().is_some().then(|| {
                row().child(
                    kit_button("Split at commas", ButtonVariant::Ghost, p)
                        .key("company-split-aliases")
                        .button_disabled(s.edit_busy || s.updates.applying)
                        .on_press(|s: &mut State, tx: &mut Tx| {
                            s.companies.split_alias_line();
                            tx.focus("company-aliases", true);
                        }),
                )
            }))
            .child(
                row()
                    .pt(Space::X4)
                    .gap(Space::X8)
                    .child(
                        kit_button("Save", ButtonVariant::Primary, p)
                            .key("company-save")
                            .button_disabled(s.org_save_blocked())
                            .on_press(State::save_org),
                    )
                    .child(
                        kit_button("Cancel", ButtonVariant::Neutral, p)
                            .key("company-cancel")
                            .button_disabled(s.edit_busy)
                            .on_press(|s: &mut State| s.companies.editing = false),
                    ),
            ),
    )
}
pub(super) fn person_company_choices(s: &State) -> Vec<(String, String)> {
    let mut choices: Vec<_> = live_orgs(&s.orgs)
        .into_iter()
        .map(|(id, o)| (id.to_owned(), o.name.clone()))
        .collect();
    for company in s.companies.data.catalog.records.values() {
        let id = legacy_company_org_id(company);
        if !s.orgs.orgs.contains_key(&id) && s.orgs.resolve_org_id(&id).0 == id {
            choices.push((company.id.clone(), company.name.clone()));
        }
    }
    choices.sort_by_key(|(_, name)| name.to_lowercase());
    choices
}
fn inferred_person_company(s: &State) -> Option<(String, String)> {
    let person = s.companies.person.as_deref()?;
    if s.companies.person_company.is_some()
        || !matches!(company_link(s, person), core::people::ResolvedName::Unset)
    {
        return None;
    }
    let host = email_domain(&s.companies.email.text)?;
    person_company_choices(s)
        .into_iter()
        .find(|(id, _)| s.orgs.effective_domains(id).contains(&host))
}

pub(super) fn person_editor(s: &State, k: &Kit, p: Palette, notice: Option<El>) -> El {
    let blocked = s.company_edit_blocked();
    let selected = match &s.companies.link_intent {
        LinkIntent::Keep => s
            .companies
            .person_company
            .as_ref()
            .map(|id| s.orgs.resolve_org_id(id).0),
        LinkIntent::Unlink => None,
        LinkIntent::Assign(id) => Some(id.clone()),
    };
    let inferred = inferred_person_company(s);
    let no_company = match &s.companies.link_intent {
        LinkIntent::Keep => selected.is_none() && inferred.is_none(),
        LinkIntent::Unlink => true,
        LinkIntent::Assign(_) => false,
    };
    let mut choices = row().w_full().flex_wrap().gap(Space::X6).child(
        choice_chip(
            "No company",
            "person-company-none".into(),
            no_company,
            blocked,
            p,
        )
        .on_press(|s: &mut State| s.companies.link_intent = LinkIntent::Unlink),
    );
    if let Some((id, name)) = inferred {
        let label = format!("Automatic: {name} (from email)");
        choices = choices.child(
            choice_chip(
                &label,
                format!("person-company-automatic-{id}"),
                matches!(&s.companies.link_intent, LinkIntent::Keep),
                blocked,
                p,
            )
            .on_press(|s: &mut State| s.companies.link_intent = LinkIntent::Keep),
        );
    }
    for (id, name) in person_company_choices(s) {
        choices = choices.child(
            choice_chip(
                &name,
                format!("person-company-{id}"),
                selected.as_ref() == Some(&id),
                blocked,
                p,
            )
            .on_press(move |s: &mut State| {
                s.companies.link_intent = if s
                    .companies
                    .person_company
                    .as_ref()
                    .is_some_and(|old| s.orgs.resolve_org_id(old).0 == id)
                {
                    LinkIntent::Keep
                } else {
                    LinkIntent::Assign(id.clone())
                };
            }),
        );
    }
    let in_detail_pane = s.page() == super::nav::Page::People && s.people.detail.is_some();
    let form = col()
        .key("person-company-editor")
        .w_full()
        .padding(Space::X14)
        .gap(Space::X10)
        .children((!in_detail_pane).then(|| {
            super::widgets::breadcrumb(
                "People",
                s.companies.person.as_deref().unwrap_or("Person"),
                "person-breadcrumb",
                p,
                |s| s.companies.person = None,
            )
        }))
        .child(roles::NAME.wrap(
            if in_detail_pane {
                "Company and email".to_string()
            } else {
                format!(
                    "Company for {}",
                    s.companies.person.as_deref().unwrap_or_default()
                )
            },
            p.ink,
        ))
        .child(choices)
        .child(native_field(
            TextInput::new(&s.companies.email)
                .plain()
                .label("Email (optional, typed by you)")
                .placeholder("Email (optional)")
                .on_edit(|s: &mut State| &mut s.companies.email)
                .disabled(s.edit_busy)
                .height(Size::ROW)
                .build(k)
                .key("person-email"),
            s.companies.email.focused,
            p,
        ))
        .child(roles::META.wrap(
            "Sidenote only copies email addresses. It never sends mail.",
            p.faint,
        ))
        .children(notice)
        .child(
            row()
                .gap(Space::X8)
                .child(
                    kit_button("Save person", ButtonVariant::Primary, p)
                        .key("person-company-save")
                        .button_disabled(blocked)
                        .on_press(|s: &mut State| {
                            if let Some(person) = s.companies.person.clone() {
                                let email = person_email_to_save(s, &person);
                                s.company_edit(Edit::Link {
                                    person,
                                    company: s.companies.link_intent.clone(),
                                    email,
                                });
                            }
                        }),
                )
                .child(
                    kit_button("Cancel", ButtonVariant::Neutral, p)
                        .key("person-company-cancel")
                        .button_disabled(s.edit_busy)
                        .on_press(|s: &mut State| s.companies.person = None),
                ),
        );
    cards::panel(p).my(Space::X6).child(form)
}
fn merge_dialog(s: &State, p: Palette) -> El {
    let from_org = s
        .companies
        .selected
        .as_deref()
        .and_then(|id| s.orgs.orgs.get(id))
        .filter(|r| !r.data.archived);
    let into_org = s
        .companies
        .merge_into
        .as_deref()
        .filter(|id| Some(*id) != s.companies.selected.as_deref())
        .and_then(|id| s.orgs.orgs.get(id))
        .filter(|r| !r.data.archived);
    let heading = from_org.map_or_else(
        || "Merge companies".to_string(),
        |from| format!("Merge {}", from.data.name),
    );
    let prompt = match (from_org, into_org) {
        (Some(from), Some(into)) => format!(
            "Merge {} into {}. People move with it. Names, domains and notes are kept. You can undo this merge.",
            from.data.name, into.data.name
        ),
        (Some(from), None) => format!(
            "Choose the company to keep for {}. People move with it. Names, domains and notes are kept. You can undo this merge.",
            from.data.name
        ),
        (None, _) => "This company is no longer available.".to_string(),
    };
    let confirm_label = match (from_org, into_org) {
        (Some(from), Some(into)) => format!("Merge {} into {}", from.data.name, into.data.name),
        _ => "Merge into selected company".to_string(),
    };
    let mut out = col()
        .key("company-merge-dialog")
        .role("dialog")
        .label("Merge companies")
        .w_full()
        .padding(Space::X16)
        .gap(Space::X10)
        .child(roles::SECTION.wrap(heading, p.ink))
        .child(roles::SMALL.wrap(prompt, p.soft));
    let mut targets = row().w_full().flex_wrap().gap(Space::X6);
    let others: Vec<_> = live_orgs(&s.orgs)
        .into_iter()
        .filter(|(id, _)| Some(*id) != s.companies.selected.as_deref())
        .collect();
    for (id, org) in &others {
        let id = id.to_string();
        targets = targets.child(
            choice_chip(
                &org.name,
                format!("company-merge-target-{id}"),
                s.companies.merge_into.as_ref() == Some(&id),
                s.edit_busy,
                p,
            )
            .on_press(move |s: &mut State| s.companies.merge_into = Some(id.clone())),
        );
    }
    out = out.child(targets);
    if others.is_empty() {
        out = out.child(roles::SMALL.wrap("Add another company before merging.", p.soft));
    }
    out.child(
        row()
            .flex_wrap()
            .pt(Space::X4)
            .gap(Space::X8)
            .child(
                kit_button(confirm_label, ButtonVariant::Primary, p)
                    .key("company-merge-confirm")
                    .button_disabled(
                        s.company_edit_blocked() || from_org.is_none() || into_org.is_none(),
                    )
                    .on_press(|s: &mut State| {
                        let (Some(from), Some(into)) =
                            (s.companies.selected.clone(), s.companies.merge_into.clone())
                        else {
                            return;
                        };
                        if from == into {
                            return;
                        }
                        let live = |id: &str| s.orgs.orgs.get(id).is_some_and(|r| !r.data.archived);
                        if !live(&from) || !live(&into) {
                            s.companies.notice = Some(COMPANY_CHANGED.into());
                            return;
                        }
                        s.org_job(move |ts| ts.merge_orgs(&from, &into).map(drop));
                    }),
            )
            .child(
                kit_button("Cancel", ButtonVariant::Neutral, p)
                    .key("company-merge-cancel")
                    .button_disabled(s.edit_busy)
                    .on_press(|s: &mut State| s.companies.merging = false),
            ),
    )
}
fn meeting_row(
    m: &core::Meeting,
    title: &str,
    icon: &'static rune::Icon,
    key: String,
    p: Palette,
) -> El {
    let id = m.id.clone();
    let title = flat(title);
    let meeting = flat(&m.title);
    super::widgets::pressable(cards::row_shell().child(cards::icon_tile(icon, p)).child(
        cards::copy(
            roles::NAME.wrap(title.as_str(), p.ink).max_lines(2),
            &format!(
                    "{} · {}",
                    meeting,
                    m.started
                        .map(|d| d.format("%-d %b %Y").to_string())
                        .unwrap_or_else(|| "Date unknown".into())
                ),
            p,
        ),
    ))
    .key(key)
    .label(format!("{title}: {meeting}"))
    .on_press(move |s: &mut State, tx: &mut rune::Tx| s.select(&id, tx))
}
fn decision_row(s: &State, group: &core::companies::DecisionGroup<'_>, i: usize, p: Palette) -> El {
    let first = group.citations[0];
    let expanded = s.companies.expanded_decisions.contains(&group.key);
    let key = group.key.clone();
    let date = first
        .started
        .map(|d| d.format("%-d %b").to_string())
        .unwrap_or_else(|| "Date unknown".into());
    let earlier = group.citations.len() - 1;
    let extra = match earlier {
        0 => String::new(),
        1 => " \u{b7} also in 1 earlier meeting".into(),
        n => format!(" \u{b7} also in {n} earlier meetings"),
    };
    let source = first.id.clone();
    let title = flat(&first.title);
    let copy = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            super::widgets::pressable(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        roles::NAME
                            .wrap(group.text, p.ink)
                            .max_lines(2)
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(icons::draw(
                        if expanded {
                            &icons::CHEVRON_DOWN
                        } else {
                            &icons::CHEVRON_RIGHT
                        },
                        16.0,
                        p.soft,
                    )),
            )
            .key(format!("company-decision-{i}"))
            .label(format!("Meeting citations for {}", group.text))
            .expanded(expanded)
            .on_press(move |s: &mut State| {
                if !s.companies.expanded_decisions.remove(&key) {
                    s.companies.expanded_decisions.insert(key.clone());
                }
            }),
        )
        .child(
            super::widgets::pressable(
                roles::META.wrap(format!("{title} \u{b7} {date}{extra}"), p.soft),
            )
            .key(format!("company-decision-source-{i}"))
            .label(format!("Open {title}"))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| s.select(&source, tx)),
        );
    let mut out = col().w_full().child(
        cards::row_shell()
            .child(cards::icon_tile(&icons::FLAG, p))
            .child(copy),
    );
    if expanded {
        for (j, meeting) in group.citations.iter().enumerate() {
            out = out.child(meeting_row(
                meeting,
                &meeting.title,
                &icons::MEETINGS,
                format!("company-decision-citation-{i}-{j}"),
                p,
            ));
        }
    }
    out
}
fn task_columns(theirs: El, ours: El, narrow: bool) -> El {
    if narrow {
        col().w_full().gap(18.0).child(theirs).child(ours)
    } else {
        row()
            .w_full()
            .gap(20.0)
            .items_start()
            .child(theirs.grow(1.0).min_w(0.0))
            .child(ours.grow(1.0).min_w(0.0))
    }
}

fn task_group(
    key: &str,
    title: String,
    empty: String,
    tasks: &[&core::TaskItem],
    icon: &'static rune::Icon,
    p: Palette,
) -> El {
    if tasks.is_empty() {
        return empty_state(&title, &empty, None, p).key(key);
    }
    let mut out = col()
        .key(key)
        .w_full()
        .gap(8.0)
        .child(roles::GROUP.wrap(title, p.ink).wrap_anywhere().w_full());
    let mut panel = cards::panel(p);
    for (i, t) in tasks.iter().enumerate() {
        if i > 0 {
            panel = panel.child(hairline(p));
        }
        let id = t.meeting_id.clone();
        panel = panel.child(
            super::widgets::pressable(cards::row_shell().child(cards::icon_tile(icon, p)).child(
                cards::copy(
                    roles::NAME.wrap(flat(&t.title), p.ink).max_lines(2),
                    &format!(
                        "{} · {}",
                        t.owner.as_deref().unwrap_or("No owner"),
                        flat(&t.meeting_title)
                    ),
                    p,
                ),
            ))
            .key(format!("company-task-{}-{}", t.meeting_id, t.index))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| s.select(&id, tx)),
        );
    }
    out = out.child(panel);
    out
}
pub(super) fn company_notice(s: &State, p: Palette) -> Option<El> {
    if s.companies.read_error || s.companies.org_read_error {
        let reading = s.companies.reading;
        Some(
            error_state(
                "Could not read companies",
                if reading {
                    "Reading companies..."
                } else {
                    "Your saved files are kept."
                },
                Some(
                    button("Retry", "company-read-retry", p)
                        .button_disabled(s.edit_busy || reading)
                        .on_press(State::retry_company_read),
                ),
                p,
            )
            .key("company-notice"),
        )
    } else {
        s.companies
            .notice
            .as_deref()
            .map(|message| error_state("Company error", message, None, p).key("company-notice"))
    }
}

pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let content_width = s.app_w.get() - super::nav::width(s) - 2.0 * SIDE_GUTTER;
    let read_failed = s.companies.read_error || s.companies.org_read_error;
    let mut doc = col()
        .w_full()
        .min_w(0.0)
        .py(24.0)
        .gap(12.0)
        .children(s.edit_busy.then(|| {
            loading_state("Saving changes...", s, p)
                .role("status")
                .key("company-saving")
        }))
        .children(company_notice(s, p));
    if !s.orgs.problems.is_empty() {
        let mut problems = col().w_full().gap(8.0);
        for (index, problem) in s.orgs.problems.iter().enumerate() {
            problems = problems.child(
                error_state("Some companies could not be read", problem, None, p)
                    .key(format!("company-org-problem-{index}")),
            );
        }
        doc = doc.child(problems.key("company-org-problems"));
    }
    if let Some((op, merge)) = s
        .orgs
        .own_device
        .as_deref()
        .and_then(|device| latest_merge(&s.orgs, device))
    {
        let op = op.to_string();
        doc = doc.child(
            row()
                .flex_wrap()
                .gap(8.0)
                .child(roles::META.wrap(format!("{} saved", merge.label), p.soft))
                .child(
                    crate::ui::widgets::action("Undo", p)
                        .key("company-undo")
                        .button_disabled(s.company_edit_blocked())
                        .on_press(move |s: &mut State| {
                            let op = op.clone();
                            s.org_job(move |ts| ts.undo_org_merge(&op).map(drop));
                        }),
                ),
        );
    }
    let company = s.companies.selected.as_ref().and_then(|id| {
        let org = s.orgs.orgs.get(&s.orgs.resolve_org_id(id).0)?;
        Some((id.as_str(), &org.data))
    });
    let Some((cid, c)) = company else {
        doc = doc.child(screen_header(
            rune::text("Companies").key("companies-title"),
            None,
            vec![
                button("Add company", "company-add", p)
                    .button_disabled(s.org_save_blocked() || s.companies.archived_draft_open())
                    .on_press(State::press_add_company),
            ],
            p,
        ));
        if s.companies.editing {
            doc = doc.child(editor(s, k, p));
        }
        let orgs = live_orgs(&s.orgs);
        let moving = legacy_migration_pending(
            &s.orgs,
            &s.companies.data,
            s.companies.org_migration_complete,
        );
        if moving {
            doc = doc.child(if s.companies.migrating {
                loading_state("Moving companies to the new directory...", s, p)
                    .role("status")
                    .key("company-migrating")
            } else {
                error_state(
                    "Companies are not ready",
                    if s.companies.reading {
                        "Reading companies..."
                    } else {
                        "Your saved files are kept."
                    },
                    Some(
                        button("Retry", "company-read-retry", p)
                            .button_disabled(s.edit_busy || read_failed || s.companies.reading)
                            .on_press(State::retry_company_read),
                    ),
                    p,
                )
                .key("company-not-ready")
            });
        }
        if orgs.is_empty() {
            if !moving
                && !read_failed
                && (s.companies.reading || s.companies.pending_open.is_some() || s.orgs_unread())
            {
                doc = doc.child(
                    loading_state("Reading companies...", s, p)
                        .role("status")
                        .key("company-reading"),
                );
            } else if !moving && !read_failed && !s.edit_busy {
                doc = doc.child(empty_state(
                    "No companies yet",
                    "Add a company, then choose it for a person in People.",
                    None,
                    p,
                ));
            }
        } else {
            let mut panel = cards::panel(p);
            for (i, (id, org)) in orgs.iter().enumerate() {
                if i > 0 {
                    panel = panel.child(hairline(p));
                }
                let (key, open) = (format!("company-{id}"), id.to_string());
                let domains = s.orgs.effective_domains(id);
                let sub = match domains.len() {
                    0 => "Company".to_string(),
                    1 => domains.iter().next().cloned().unwrap_or_default(),
                    n => format!(
                        "{} +{}",
                        domains.iter().next().unwrap_or(&String::new()),
                        n - 1
                    ),
                };
                panel = panel.child(
                    super::widgets::pressable(
                        cards::row_shell()
                            .child(cards::icon_tile(&icons::BUILDING_2, p))
                            .child(cards::copy(
                                roles::NAME
                                    .wrap(&org.name, p.ink)
                                    .max_lines(2)
                                    .help_when_truncated(&org.name),
                                &sub,
                                p,
                            )),
                    )
                    .key(key)
                    .on_press(move |s: &mut State| s.open_company(Some(open.clone()))),
                );
            }
            doc = doc.child(panel);
        }
        return col()
            .key("meeting-pane")
            .w_full()
            .grow(1.0)
            .min_h(crate::ui::kit::tokens::Space::X0)
            .child(super::widgets::scroll(
                page_shell(doc, None, p),
                "companies-scroll",
            ))
            .children(ask::recording_dock(s, p));
    };
    doc = doc.child(super::widgets::breadcrumb(
        "People",
        &c.name,
        "company-breadcrumb",
        p,
        |s| s.open_people_tab(1),
    ));
    let data = org_query(s, cid, &s.meetings, &s.tasks.all);
    doc = doc.child(screen_header(
        rune::text(&c.name)
            .key("company-title")
            .max_lines(2)
            .help_when_truncated(&c.name),
        Some(roles::META.wrap(
            format!(
                    "{} people \u{b7} {} meetings \u{b7} Last seen {} \u{b7} {} open",
                    data.people.len(),
                    data.meetings.len(),
                    data.meetings
                        .first()
                        .and_then(|m| m.started)
                        .map(|d| d.format("%-d %b").to_string())
                        .unwrap_or_else(|| "Not yet".into()),
                    data.open.len()
                ),
            p.soft,
        )),
        vec![
            button("More", "company-more", p)
                .button_disabled(s.edit_busy)
                .on_press(State::press_more),
        ],
        p,
    ));
    if s.companies.editing {
        doc = doc.child(editor(s, k, p)).child(
            button("Merge companies", "company-merge-open", p)
                .button_disabled(s.edit_busy)
                .on_press(|s: &mut State| {
                    s.companies.keep_form();
                    s.companies.merging = true;
                    s.companies.merge_into = None;
                }),
        );
    }
    if s.companies.merging {
        doc = doc.child(cards::panel(p).child(merge_dialog(s, p)));
    }
    doc = doc.child(ask::overlay(s, k, p, layer));
    let mut shortcuts = row().key("company-shortcuts").w_full().flex_wrap().gap(6.0);
    for (i, q) in [
        "Where do things stand?",
        "What are they waiting on from us?",
        "Prep my next call",
    ]
    .iter()
    .enumerate()
    {
        let q = q.to_string();
        shortcuts = shortcuts.child(button(&q, &format!("company-ask-{i}"), p).on_press(
            move |s: &mut State| {
                s.question = TextEdit::new(&q);
                s.question.focused = true;
                s.ask_open = true;
            },
        ));
    }
    let company_tabs = tabs_row(
        ["Overview", "People", "Meetings", "Decisions"]
            .into_iter()
            .enumerate()
            .map(|(i, label)| {
                let selected = s.companies.tab == i;
                kit_tab("company-tabs", label, None::<String>, selected, p)
                    .key(format!("company-tab-{i}"))
                    .focus_selected(selected)
                    .focus_ring(Space::X2, Space::X1, p.accent)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.companies.tab = i;
                        tx.scroll_to_y("companies-scroll", 0.0);
                    })
            }),
    )
    .key("company-tabs")
    .role("tablist")
    .label("Company tabs")
    .focus_group();
    doc = doc.child(shortcuts).child(company_tabs);
    match s.companies.tab {
        1 => {
            if data.people.is_empty() {
                doc = doc.child(empty_state(
                    "No people linked yet",
                    "People linked to this company from new meetings will appear here.",
                    None,
                    p,
                ));
            } else {
                let compact = content_width < COLUMN;
                let mut panel = cards::panel(p);
                for (i, person) in data.people.iter().enumerate() {
                    if i > 0 {
                        panel = panel.child(hairline(p));
                    }
                    panel = panel.child(people::person_row(s, person, k, compact, p, layer));
                }
                doc = doc.child(people::heading(compact, None, p)).child(panel);
            }
        }
        2 => {
            if data.meetings.is_empty() {
                doc = doc.child(no_company_meetings(p));
            } else {
                let mut panel = cards::panel(p);
                for (i, m) in data.meetings.iter().enumerate() {
                    if i > 0 {
                        panel = panel.child(hairline(p));
                    }
                    panel = panel.child(meeting_row(
                        m,
                        &m.title,
                        &icons::MEETINGS,
                        format!("company-meeting-{}", m.id),
                        p,
                    ));
                }
                doc = doc.child(panel);
            }
        }
        3 => {
            let groups = core::companies::group_decisions(&data.decisions);
            if groups.is_empty() {
                doc = doc.child(empty_state(
                    "No decisions yet",
                    "Decisions from this company's meeting summaries will appear here.",
                    None,
                    p,
                ));
            } else {
                let mut panel = cards::panel(p);
                for (i, group) in groups.iter().enumerate() {
                    if i > 0 {
                        panel = panel.child(hairline(p));
                    }
                    panel = panel.child(decision_row(s, group, i, p));
                }
                doc = doc.child(panel);
            }
        }
        _ => {
            doc = doc.children(domain_chips(s, cid, p));
            doc = doc.children((!c.instructions.is_empty()).then(|| {
                col()
                    .key("company-instructions-view")
                    .gap(12.0)
                    .child(roles::SECTION.wrap("How to work with them", p.ink))
                    .child(roles::SMALL.wrap(&c.instructions, p.soft))
            }));
            let notes = merged_org_notes(&s.orgs, cid);
            doc = doc.child(if notes.is_empty() {
                empty_state(
                    "Who they are",
                    "Use More to add notes about this company.",
                    None,
                    p,
                )
            } else {
                let mut out = col()
                    .gap(12.0)
                    .child(roles::SECTION.wrap("Who they are", p.ink));
                for (name, note, survivor) in notes {
                    let mut block = col().gap(4.0);
                    if !survivor {
                        block = block.child(
                            roles::META.wrap(format!("From merged company {name}"), p.faint),
                        );
                    }
                    out = out.child(block.child(roles::SMALL.wrap(note, p.soft)));
                }
                out
            });
            if let Some(m) = data.meetings.first() {
                doc = doc.child(cards::panel(p).child(meeting_row(
                    m,
                    "Last meeting",
                    &icons::MEETINGS,
                    "company-last-meeting".into(),
                    p,
                )));
            } else {
                doc = doc.child(no_company_meetings(p));
            }
            let known_external = data
                .people
                .iter()
                .all(|person| person.side == Some(core::people::Side::External));
            let theirs = task_group(
                "company-tasks-theirs",
                if known_external {
                    format!("Waiting on {}", c.name)
                } else {
                    format!("Open items involving {}", c.name)
                },
                format!("Nothing waiting on {}.", c.name),
                &data.open,
                if known_external {
                    &icons::CIRCLE_PAUSE
                } else {
                    &icons::CIRCLE
                },
                p,
            );
            let ours = task_group(
                "company-tasks-ours",
                "Our tasks".into(),
                format!("No open tasks for {}.", c.name),
                &data.ours,
                &icons::CIRCLE,
                p,
            );
            doc = doc.child(task_columns(theirs, ours, narrow));
        }
    }
    col()
        .key("meeting-pane")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(super::widgets::scroll(
            page_shell(doc, None, p),
            "companies-scroll",
        ))
}

/// Every domain the org owns (merged-in orgs included) as chips, plus a note when another
/// company claims one of them.
fn domain_chips(s: &State, id: &str, p: Palette) -> Option<El> {
    let domains = s.orgs.effective_domains(id);
    if domains.is_empty() {
        return None;
    }
    let canon = s.orgs.resolve_org_id(id).0;
    let mut chips = row()
        .key("company-domains")
        .w_full()
        .flex_wrap()
        .gap(Space::X6);
    let mut shared = Vec::new();
    for d in &domains {
        if s.orgs.find_by_domain(d).iter().any(|o| *o != canon) {
            shared.push(d.as_str());
        }
        chips = chips.child(
            row()
                .h(Size::CHIP)
                .px(Space::X10)
                .items_center()
                .radius(Radius::CHIP)
                .fill(p.chip)
                .child(roles::CONTROL.line(d, p.soft)),
        );
    }
    Some(
        col()
            .gap(Space::X6)
            .child(chips)
            .children((!shared.is_empty()).then(|| {
                roles::META.wrap(
                    format!("Another company also uses {}.", shared.join(", ")),
                    p.faint,
                )
            })),
    )
}

fn no_company_meetings(p: Palette) -> El {
    empty_state(
        "No meetings yet",
        "Meetings with this company will appear here.",
        None,
        p,
    )
}

pub fn scene(s: &mut State, tab: usize, empty: bool, merge: bool) {
    s.go_home();
    super::hex::scene(s, false);
    super::scene_agents(s, super::ALL_AGENTS);
    s.refresh_ask_model_input();
    let id = "fixture-northwind".to_string();
    let org = |name: &str, domains: &[&str]| Organization {
        name: name.into(),
        domains: domains.iter().map(|d| d.to_string()).collect(),
        kind: OrgKind::Partner,
        notes: "Prototype workshop partner. Keep the next sample small.".into(),
        instructions: "Lead with the sample plan; keep pricing out of first replies.".into(),
        ..Default::default()
    };
    let register =
        |o| meetings_domain::entity::Register::new(meetings_domain::PERSONAL_WORKSPACE_ID, o);
    let mut orgs = OrgsSnapshot::default();
    orgs.orgs.insert(
        id.clone(),
        register(org("Northwind", &["northwind.example", "northwind.co"])),
    );
    orgs.orgs.insert(
        "fixture-lumen".into(),
        register(Organization {
            name: "Lumen".into(),
            ..Default::default()
        }),
    );
    s.orgs = std::sync::Arc::new(orgs);
    for (cid, name) in [(&id, "Northwind"), (&"fixture-lumen".to_string(), "Lumen")] {
        s.companies.data.catalog.records.insert(
            cid.clone(),
            Company {
                id: cid.clone(),
                name: name.into(),
                ..Default::default()
            },
        );
    }
    if !empty {
        for name in ["Dana Ortiz", "Leo Park"] {
            s.companies.data.catalog.people.insert(
                core::people::key(name),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some(id.clone()),
                    email: None,
                },
            );
        }
    }
    s.companies.open = true;
    s.companies.selected = Some(id);
    s.companies.tab = tab;
    s.companies.merging = merge;
    s.sidebar_open.set(s.app_w.get() > 820.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        Event, edit_worker, mutation_generation, pin_mutation_generation, refresh, theme,
    };
    use rune::{Env, Runtime, text::TextSystem};
    use sidenote::core::orgs::{ORGS_STORE, OrgMerge};
    use std::{fs, time::Duration};

    fn directory(root: &Path) -> Runtime<State> {
        directory_at(root, 360.0)
    }

    fn directory_at(root: &Path, width: f32) -> Runtime<State> {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        state.sidebar_open.set(false);
        state.store.root = root.into();
        state.companies = CompanyUi::default();
        state.app_w.set(width);
        state.open_company(None);
        state.scan_tx = Some(refresh::observing_handle().0);
        let mut rt = Runtime::with_text(
            state,
            crate::ui::view,
            (width, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        rt.frame(0.0);
        rt.frame(0.25);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn tap_save(rt: &mut Runtime<State>) {
        rt.update(|_, tx| tx.scroll_into_view("company-save"));
        rt.settle_all();
        rt.frame(0.0);
        tap(rt, "company-save");
    }

    fn shows(rt: &Runtime<State>, text: &str) -> bool {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(text))
    }

    fn drain(rt: &mut Runtime<State>) {
        rt.update(|s, _| {
            while s.edit_busy {
                let event = s.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                s.apply_event(event);
            }
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    fn company_read_requests(rt: &Runtime<State>) -> u64 {
        rt.state.scan_tx.as_ref().unwrap().company_read_requests()
    }

    fn press_retry_key(rt: &mut Runtime<State>) {
        rt.update(|_, tx| tx.focus("company-read-retry", true));
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    const LONG_COMPANY: &str = "averylongcompanynamethatneverbreaksbecausetherearenowhitespacesorhyphensinithereanywhereatall";

    fn layout_task() -> core::TaskItem {
        core::TaskItem {
            meeting_id: "meeting".into(),
            meeting_title: "Meeting".into(),
            meeting_date: None,
            meeting_rank: 0,
            index: 0,
            task: "Follow up".into(),
            stable_id: "stable".into(),
            title: "Follow up".into(),
            description: String::new(),
            status: core::TaskStatus::Todo,
            waiting_on: None,
            waiting_label: None,
            subtasks: Vec::new(),
            team: String::new(),
            owner: Some("External Person".into()),
            due: None,
            due_date: None,
            due_default: false,
            stamp: None,
            project: String::new(),
            area_id: None,
            mine: None,
            done: false,
            edited: false,
            manual: false,
        }
    }

    fn task_layout_view(state: &(bool, bool), _: &mut rune::Cx<(bool, bool)>) -> El {
        let (narrow, populated) = *state;
        let p = theme::palette(true);
        let item = layout_task();
        let empty: [&core::TaskItem; 0] = [];
        let open = if populated { vec![&item] } else { Vec::new() };
        let theirs = task_group(
            "company-tasks-theirs",
            format!("Waiting on {LONG_COMPANY}"),
            format!("Nothing waiting on {LONG_COMPANY}."),
            &open,
            &icons::CIRCLE_PAUSE,
            p,
        );
        let ours = task_group(
            "company-tasks-ours",
            "Our tasks".into(),
            format!("No open tasks for {LONG_COMPANY}."),
            &empty,
            &icons::CIRCLE,
            p,
        );
        col().w_full().child(task_columns(theirs, ours, narrow))
    }

    fn task_layout_runtime(width: f32) -> Runtime<(bool, bool)> {
        Runtime::with_text(
            (false, false),
            task_layout_view,
            (width, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        )
    }

    fn assert_text_inside(rt: &Runtime<(bool, bool)>, key: &str, value: &str, width: f32) {
        let group = rt.presented(key).unwrap().0;
        assert!(group[0] >= -0.5, "{key} group left {group:?}");
        assert!(
            group[0] + group[2] <= width + 0.5,
            "{key} group right {group:?} viewport {width}"
        );
        let rect = rt
            .elements()
            .iter()
            .find(|e| e.text.as_deref() == Some(value))
            .unwrap_or_else(|| panic!("missing {value}"))
            .rect;
        assert!(
            rect[0] + 0.5 >= group[0],
            "{value} left {rect:?} group {group:?}"
        );
        assert!(
            rect[0] + rect[2] <= group[0] + group[2] + 0.5,
            "{value} right {rect:?} group {group:?}"
        );
    }

    #[test]
    fn company_task_group_text_stays_inside_columns() {
        let waiting = format!("Waiting on {LONG_COMPANY}");
        let nothing = format!("Nothing waiting on {LONG_COMPANY}.");
        let no_open = format!("No open tasks for {LONG_COMPANY}.");
        let mut rt = task_layout_runtime(1100.0);
        for (width, narrow) in [(1100.0, false), (360.0, true)] {
            rt.update(|s, _| {
                s.0 = narrow;
                s.1 = false;
            });
            rt.set_viewport((width, 900.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);
            rt.frame(0.0);
            assert_text_inside(&rt, "company-tasks-theirs", &nothing, width);
            assert_text_inside(&rt, "company-tasks-ours", &no_open, width);

            rt.update(|s, _| s.1 = true);
            rt.settle_all();
            rt.frame(0.0);
            rt.frame(0.0);
            assert_text_inside(&rt, "company-tasks-theirs", &waiting, width);
            assert_text_inside(&rt, "company-tasks-ours", &no_open, width);
        }
    }

    fn reg<T>(data: T) -> meetings_domain::entity::Register<T> {
        meetings_domain::entity::Register::new(meetings_domain::PERSONAL_WORKSPACE_ID, data)
    }

    fn org(name: &str, domains: &[&str]) -> Organization {
        Organization {
            name: name.into(),
            domains: domains.iter().map(|d| d.to_string()).collect(),
            ..Default::default()
        }
    }

    fn set_orgs(s: &mut State, orgs: OrgsSnapshot) {
        s.orgs = std::sync::Arc::new(orgs);
    }

    fn refresh_catalog_at(rt: &mut Runtime<State>, companies: Option<Companies>, stale: bool) {
        rt.update(|s, _| {
            let _pin = pin_mutation_generation();
            let generation = mutation_generation();
            let options = s.refresh_options();
            let mut data = refresh::Data::read(options);
            data.companies = companies;
            s.apply_event(Event::Refreshed(refresh::Result {
                transcript: None,
                generation: if stale {
                    generation.wrapping_sub(1)
                } else {
                    generation
                },
                options,
                data: Some(Box::new(data)),
            }));
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    fn refresh_catalog(rt: &mut Runtime<State>, companies: Option<Companies>) {
        refresh_catalog_at(rt, companies, false);
    }

    #[test]
    fn background_read_failure_gates_save_until_catalog_recovers() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        tap(&mut rt, "company-add");
        let save_disabled = |rt: &Runtime<State>| {
            rt.elements()
                .iter()
                .find(|e| e.key.as_deref() == Some("company-save"))
                .unwrap()
                .inert
        };
        assert!(!save_disabled(&rt));
        refresh_catalog(&mut rt, None);
        assert!(shows(&rt, "Could not read companies"));
        assert!(save_disabled(&rt));

        refresh_catalog(&mut rt, Some(Companies::default()));
        assert!(rt.find("company-read-retry").is_none());
        assert!(!save_disabled(&rt));

        refresh_catalog(&mut rt, None);
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Reading companies..."));
        assert!(shows(&rt, "Could not read companies"));

        refresh_catalog(&mut rt, Some(Companies::default()));
        assert!(!shows(&rt, "Reading companies..."));
        assert!(!shows(&rt, "Could not read companies"));
        assert!(!save_disabled(&rt));
    }

    #[test]
    fn retry_press_requests_the_worker_without_reading_the_disk() {
        let root = tempfile::tempdir().unwrap();
        let catalog = root.path().join("state");
        fs::write(&catalog, "Blocked catalog path").unwrap();
        let mut rt = directory(&catalog);
        assert!(shows(&rt, "Could not read companies"));

        let scope = core::file_reads::Scope::begin();
        tap(&mut rt, "company-read-retry");
        let stats = scope.stats();
        assert_eq!((stats.reads, stats.entries, stats.skipped), (0, 0, 0));
        drop(scope);
        assert_eq!(company_read_requests(&rt), 1);
        assert!(shows(&rt, "Reading companies..."));
    }

    #[test]
    fn a_second_retry_press_merges_into_the_running_read() {
        let root = tempfile::tempdir().unwrap();
        let catalog = root.path().join("state");
        fs::write(&catalog, "Blocked catalog path").unwrap();
        let mut rt = directory(&catalog);

        tap(&mut rt, "company-read-retry");
        rt.update(|s, _| s.retry_company_read());
        assert_eq!(company_read_requests(&rt), 1);
        assert!(shows(&rt, "Reading companies..."));
    }

    #[test]
    fn a_background_refresh_finishing_during_retry_applies_and_ends_reading() {
        let root = tempfile::tempdir().unwrap();
        let catalog = root.path().join("state");
        fs::write(&catalog, "Blocked catalog path").unwrap();
        let mut rt = directory(&catalog);
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Reading companies..."));

        fs::remove_file(&catalog).unwrap();
        fs::create_dir(&catalog).unwrap();
        Companies::save_company(
            &catalog,
            Company {
                name: "Cedar".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let companies = Companies::load(&catalog).unwrap();
        refresh_catalog(&mut rt, Some(companies));
        drain(&mut rt);
        assert!(!shows(&rt, "Reading companies..."));
        assert!(!shows(&rt, "Could not read companies"));
        assert!(shows(&rt, "Cedar"));
    }

    #[test]
    fn a_failed_read_ends_reading_and_brings_back_retry() {
        let root = tempfile::tempdir().unwrap();
        let catalog = root.path().join("state");
        fs::write(&catalog, "Blocked catalog path").unwrap();
        let mut rt = directory(&catalog);
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Reading companies..."));

        refresh_catalog(&mut rt, None);
        assert!(!shows(&rt, "Reading companies..."));
        assert!(shows(&rt, "Could not read companies"));
        assert!(rt.find("company-read-retry").is_some());
    }

    #[test]
    fn a_stale_read_dropped_as_outdated_still_ends_reading() {
        let root = tempfile::tempdir().unwrap();
        let catalog = root.path().join("state");
        fs::write(&catalog, "Blocked catalog path").unwrap();
        let mut rt = directory(&catalog);
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Reading companies..."));

        rt.update(|s, _| {
            let options = s.refresh_options();
            let data = refresh::Data::read(options);
            s.apply_event(Event::Refreshed(refresh::Result {
                transcript: None,
                generation: mutation_generation().wrapping_sub(1),
                options,
                data: Some(Box::new(data)),
            }));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(!shows(&rt, "Reading companies..."));
        assert!(shows(&rt, "Could not read companies"));
    }

    #[test]
    fn successful_company_edit_clears_a_catalog_read_error() {
        let root = tempfile::tempdir().unwrap();
        let state_root = root.path().join("state");
        fs::write(&state_root, "Blocked catalog path").unwrap();
        let mut rt = directory(&state_root);
        assert!(shows(&rt, "Could not read companies"));
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Reading companies..."));
        fs::remove_file(&state_root).unwrap();
        fs::create_dir(&state_root).unwrap();
        rt.update(|s, _| {
            s.apply_event(Event::Edited(edit_worker::Completion::Company(Ok(
                Box::default(),
            ))));
            let options = s.refresh_options();
            with_current_hub_result(s, &state_root, options, |s, result| {
                assert!(s.apply_hub_result(result));
            });
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(!shows(&rt, "Reading companies..."));
        assert!(rt.find("company-read-retry").is_none());
        assert!(shows(&rt, "No companies yet"));
    }

    #[test]
    fn failed_migration_stays_blocked_until_retry_migrates() {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join("people.json");
        fs::write(&legacy, "{").unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.companies = CompanyUi::load(root.path());
            s.companies.open = true;
        });
        assert!(rt.state.company_edit_blocked());
        let data = Companies::load(root.path()).unwrap();
        assert!(!data.catalog.migrated);
        refresh_catalog(&mut rt, Some(data));
        assert!(shows(&rt, "Could not read companies"));
        assert!(rt.find("company-read-retry").is_some());
        assert!(rt.state.company_edit_blocked());
        let people = r#"{"people":[{"name":"Tamsin Vale","company":"Cedar"}]}"#;
        fs::write(&legacy, people).unwrap();
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Reading companies..."));
        let data = Companies::migrate(root.path()).unwrap();
        assert!(data.catalog.migrated);
        refresh_catalog(&mut rt, Some(data));
        drain(&mut rt);
        assert!(rt.find("company-read-retry").is_none());
        assert!(!shows(&rt, "Could not read companies"));
        assert!(!rt.state.company_edit_blocked());
        assert!(shows(&rt, "Cedar"));
    }

    fn retry_org_move_after_an_interrupted_read(stale: bool) {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join("people.json");
        fs::write(&legacy, "{").unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.companies = CompanyUi::load(root.path());
            s.companies.open = true;
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(shows(&rt, "Could not read companies"));

        let people = r#"{"people":[{"name":"Tamsin Vale","company":"Cedar"}]}"#;
        fs::write(&legacy, people).unwrap();
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Reading companies..."));
        assert_eq!(company_read_requests(&rt), 1);

        if stale {
            refresh_catalog_at(&mut rt, Some(Companies::default()), true);
        } else {
            refresh_catalog(&mut rt, None);
        }
        assert!(!shows(&rt, "Reading companies..."));
        assert!(shows(&rt, "Could not read companies"));

        let data = Companies::migrate(root.path()).unwrap();
        assert!(data.catalog.migrated);
        refresh_catalog(&mut rt, Some(data));
        drain(&mut rt);
        assert_eq!(company_read_requests(&rt), 1);
        assert!(shows(&rt, "Cedar"));
        assert!(!shows(&rt, "Companies are not ready"));
        assert!(!shows(&rt, "Could not read companies"));
        assert!(rt.find("company-read-retry").is_none());
    }

    #[test]
    fn retry_org_move_survives_a_dropped_older_read() {
        retry_org_move_after_an_interrupted_read(true);
    }

    #[test]
    fn retry_org_move_survives_a_failed_first_read() {
        retry_org_move_after_an_interrupted_read(false);
    }

    #[test]
    fn partially_migrated_store_resumes_and_late_legacy_companies_are_migrated() {
        let root = tempfile::tempdir().unwrap();
        for (id, name) in [("c-000", "Cedar"), ("c-001", "Lumen")] {
            Companies::save_company(
                root.path(),
                Company {
                    id: id.into(),
                    name: name.into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("c-000", |o| o.name = "Cedar".into())
            .unwrap();

        let mut rt = directory(root.path());
        drain(&mut rt);
        assert!(rt.state.orgs.orgs.contains_key("c-000"));
        assert!(rt.state.orgs.orgs.contains_key("c-001"));
        assert_eq!(store.migrate_legacy_orgs().unwrap().migrated_orgs, 0);

        Companies::save_company(
            root.path(),
            Company {
                id: "c-late".into(),
                name: "Late Co".into(),
                domain: Some("late.example.com".into()),
                notes: Some("late note".into()),
                aliases: vec![],
            },
        )
        .unwrap();
        rt.update(|s, _| s.open_company(None));
        refresh_catalog(&mut rt, Some(Companies::load(root.path()).unwrap()));
        drain(&mut rt);
        let orgs = store.orgs_snapshot().unwrap();
        assert_eq!(orgs.orgs["c-late"].data.name, "Late Co");
        assert_eq!(orgs.orgs["c-late"].data.domains, vec!["late.example.com"]);
        assert_eq!(orgs.orgs["c-late"].data.notes, "late note");
    }

    #[test]
    fn migration_finishes_when_entries_exist_but_the_marker_is_missing() {
        let root = tempfile::tempdir().unwrap();
        Companies::save_company(
            root.path(),
            Company {
                id: "c-000".into(),
                name: "Cedar".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("c-000", |o| o.name = "Cedar".into())
            .unwrap();

        let mut rt = directory(root.path());
        drain(&mut rt);
        let restart = store.migrate_legacy_orgs().unwrap();
        assert_eq!(restart.migrated_orgs, 0);
        assert_eq!(restart.skipped_existing, 0);
    }

    #[test]
    fn invalid_org_text_does_not_write_legacy_company_and_retry_succeeds() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        tap(&mut rt, "company-add");
        rt.update(|s, _| {
            s.companies.name = TextEdit::new("Cedar");
            s.companies.notes = TextEdit::new("n".repeat(32 * 1024 + 1));
        });
        tap(&mut rt, "company-save");
        assert!(!rt.state.edit_busy);
        assert_eq!(
            rt.state.companies.notice.as_deref(),
            Some("Text limit is 32 KiB")
        );
        assert!(
            Companies::load(root.path())
                .unwrap()
                .catalog
                .records
                .is_empty()
        );

        rt.update(|s, _| s.companies.notes = TextEdit::new("small"));
        tap(&mut rt, "company-save");
        drain(&mut rt);
        let companies = Companies::load(root.path()).unwrap();
        assert!(companies.catalog.records.is_empty());
        let orgs = core::TaskStore::new(root.path().to_path_buf())
            .orgs_snapshot()
            .unwrap();
        assert_eq!(orgs.orgs.len(), 1);
        assert!(
            orgs.orgs
                .values()
                .any(|o| o.data.name == "Cedar" && o.data.notes == "small")
        );
    }

    #[test]
    fn failed_org_save_retry_reuses_company_id_without_duplicating() {
        let root = tempfile::tempdir().unwrap();
        let device = "1".repeat(32);
        fs::write(
            root.path().join("device.json"),
            serde_json::to_vec(&serde_json::json!({"id": device.clone(), "name": "test-device"}))
                .unwrap(),
        )
        .unwrap();
        let mut rt = directory(root.path());
        tap(&mut rt, "company-add");
        rt.update(|s, _| s.companies.name = TextEdit::new("Cedar"));
        let org_store = root
            .path()
            .join("state")
            .join(&device)
            .join(blake3::hash(ORGS_STORE.as_bytes()).to_hex().as_str());
        fs::create_dir_all(org_store.parent().unwrap()).unwrap();
        fs::write(&org_store, "blocked").unwrap();

        tap(&mut rt, "company-save");
        drain(&mut rt);
        assert!(rt.state.companies.notice.is_some());
        let id = rt.state.companies.new_company_id.clone().unwrap();
        let companies = Companies::load(root.path()).unwrap();
        assert!(companies.catalog.records.is_empty());

        fs::remove_file(&org_store).unwrap();
        tap(&mut rt, "company-save");
        drain(&mut rt);
        let companies = Companies::load(root.path()).unwrap();
        assert!(companies.catalog.records.is_empty());
        let orgs = core::TaskStore::new(root.path().to_path_buf())
            .orgs_snapshot()
            .unwrap();
        assert_eq!(orgs.orgs.len(), 1);
        assert_eq!(orgs.orgs[id.as_str()].data.name, "Cedar");
        assert_eq!(
            rt.state.companies.new_company_id.as_deref(),
            Some(id.as_str())
        );
    }

    fn assert_catalog_retry(company: Option<&str>) {
        let root = tempfile::tempdir().unwrap();
        let catalog = root.path().join("state");
        let saved = root.path().join("saved");
        fs::create_dir(&catalog).unwrap();
        if let Some(name) = company {
            Companies::save_company(
                &catalog,
                Company {
                    name: name.into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        fs::rename(&catalog, &saved).unwrap();
        fs::write(&catalog, "Blocked catalog path").unwrap();
        assert!(Companies::load(&catalog).is_err());

        let mut rt = directory(&catalog);
        assert!(!shows(&rt, "No companies yet"));
        assert!(shows(&rt, "Could not read companies"));
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Reading companies..."));
        refresh_catalog(&mut rt, None);
        assert!(shows(&rt, "Could not read companies"));
        assert!(!shows(&rt, "No companies yet"));

        fs::remove_file(&catalog).unwrap();
        fs::rename(&saved, &catalog).unwrap();
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Reading companies..."));
        let companies = Companies::load(&catalog).unwrap();
        refresh_catalog(&mut rt, Some(companies));
        drain(&mut rt);
        rt.update(|s, _| {
            let options = s.refresh_options();
            with_current_hub_result(s, &catalog, options, |s, result| {
                assert!(s.apply_hub_result(result));
            });
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("company-read-retry").is_none());
        assert!(!shows(&rt, "Could not read companies"));
        assert!(!shows(&rt, "Company error"));
        assert_eq!(shows(&rt, "No companies yet"), company.is_none());
        if let Some(name) = company {
            assert!(shows(&rt, name));
        }
    }

    #[test]
    fn retry_restores_a_saved_company_without_a_stale_read_error() {
        assert_catalog_retry(Some("Cedar"));
    }

    #[test]
    fn retry_shows_empty_only_after_a_successful_empty_read() {
        assert_catalog_retry(None);
    }

    #[test]
    fn first_company_save_shows_progress_without_the_empty_state() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        assert!(shows(&rt, "No companies yet"));
        tap(&mut rt, "company-add");
        rt.update(|s, _| s.companies.name = TextEdit::new("Cedar"));
        rt.frame(0.0);
        tap(&mut rt, "company-save");
        assert!(shows(&rt, "Saving changes..."));
        assert!(!shows(&rt, "No companies yet"));

        rt.update(|s, _| {
            while s.edit_busy {
                let event = s.events_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                s.apply_event(event);
            }
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(!shows(&rt, "Saving changes..."));
        assert!(shows(&rt, "Cedar"));
    }

    #[test]
    fn ui_created_company_reappears_when_directory_reopens_from_the_same_data_dir() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        tap(&mut rt, "company-add");
        rt.update(|s, _| {
            s.companies.name = TextEdit::new("QA Org");
            s.companies.domains = TextEdit::new("qa.example");
        });
        tap(&mut rt, "company-save");
        drain(&mut rt);
        assert!(shows(&rt, "QA Org"));
        drop(rt);

        let restarted = directory(root.path());
        assert!(shows(&restarted, "QA Org"));
    }

    #[test]
    fn internationalized_company_domain_saves_in_canonical_form() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        tap(&mut rt, "company-add");
        rt.update(|s, _| {
            s.companies.name = TextEdit::new("Société");
            s.companies.domains = TextEdit::new("société.fr XN--SOCIT-ESAB.FR");
        });
        tap(&mut rt, "company-save");
        drain(&mut rt);
        let id = rt.state.companies.new_company_id.clone().unwrap();
        assert_eq!(
            rt.state.orgs.orgs[&id].data.domains,
            vec!["xn--socit-esab.fr"]
        );
        assert!(rt.state.companies.domain_error.is_none());
        assert!(shows(&rt, "xn--socit-esab.fr"));
    }

    #[test]
    fn legal_forms_of_several_words_are_not_owned_aliases() {
        for (name, alias, expected) in [
            ("Contoso Pvt. Ltd.", "Pvt. Ltd.", true),
            ("Contoso, Pvt Ltd", "Pvt. Ltd.", true),
            ("Contoso Ltd.", "Pvt. Ltd.", false),
            ("Contoso", "Inc.", true),
            ("Contoso", "Ltd.", false),
            ("IBM India", "I.B.M.", false),
            ("Contoso (PT)", "P.T.", true),
            ("Contoso (Pvt. Ltd.)", "Pvt. Ltd.", true),
            ("Contoso PTX", "P.T.", false),
        ] {
            assert_eq!(bare_legal_form(name, alias), expected, "{name}: {alias}");
        }
    }

    #[test]
    fn reload_drops_archived_selection_but_keeps_an_unsaved_editor() {
        for editing in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let store = core::TaskStore::new(root.path().to_path_buf());
            store.update_org("elm", |o| o.name = "Elm".into()).unwrap();
            store
                .update_org("contoso", |o| o.name = "Contoso".into())
                .unwrap();
            let mut rt = directory(root.path());
            rt.update(|s, _| {
                s.show_company(Some("elm".into()));
                assert_eq!(s.companies.selected.as_deref(), Some("elm"));
                if editing {
                    s.edit_company();
                    s.companies.notes = TextEdit::new("Unsent notes");
                }
            });
            store.update_org("elm", |o| o.archived = true).unwrap();
            rt.update(|s, _| s.reload_orgs());
            rt.frame(0.0);
            assert!(rt.state.companies.selected.is_none());
            assert!(rt.find("company-title").is_none());
            assert_eq!(rt.state.companies.editing, editing);
            if editing {
                assert_eq!(rt.state.companies.notes.text, "Unsent notes");
                assert!(
                    rt.state
                        .companies
                        .notice
                        .as_deref()
                        .unwrap()
                        .contains("archived")
                );
                tap(&mut rt, "company-add");
                assert!(rt.state.companies.editing);
                assert_eq!(rt.state.companies.notes.text, "Unsent notes");
                rt.update(|s, _| s.open_company(Some("contoso".into())));
                assert!(rt.state.companies.editing);
                assert_eq!(rt.state.companies.edit_org.as_deref(), Some("elm"));
                assert_eq!(rt.state.companies.notes.text, "Unsent notes");
                rt.update(|s, _| s.save_org());
                assert_eq!(rt.state.companies.notice.as_deref(), Some(COMPANY_CHANGED));
                assert_eq!(rt.state.companies.notes.text, "Unsent notes");
            }
        }
    }

    #[test]
    fn a_merged_company_keeps_its_stray_legal_form_free() {
        let mut gone = org("PT Contoso", &[]);
        gone.aliases = vec!["P.T.".into(), "Contoso Asia".into()];
        let mut orgs = OrgsSnapshot::default();
        orgs.orgs.insert("keep".into(), reg(org("Contoso", &[])));
        orgs.orgs.insert("gone".into(), reg(gone));
        orgs.merges.insert(
            "gone".into(),
            reg(OrgMerge {
                into_org_id: "keep".into(),
                op_id: "op".into(),
                active: true,
                updated_at: String::new(),
            }),
        );
        let mut new = org("PT Fabrikam", &[]);
        new.aliases = vec!["P.T.".into()];
        assert_eq!(org_name_collision(&orgs, None, &new), None);
        for taken in ["Contoso Asia", "PT Contoso"] {
            new.aliases = vec![taken.into()];
            assert_eq!(
                org_name_collision(&orgs, None, &new),
                Some((taken.to_string(), "Contoso".to_string()))
            );
        }
    }

    #[test]
    fn a_backward_selection_splits_the_line_holding_the_caret() {
        let mut form = CompanyUi {
            aliases: TextEdit::new("Oak, Ash\nElm, Pine"),
            ..Default::default()
        };
        form.aliases.set_selection(14, 2);
        form.split_alias_line();
        assert_eq!(form.aliases.text, "Oak\nAsh\nElm, Pine");
    }

    #[test]
    fn alias_line_split_handles_every_line_break() {
        for separator in ["\n", "\u{85}", "\u{2028}", "\u{2029}"] {
            let mut form = CompanyUi {
                aliases: TextEdit::new(format!("Elm{separator}Oak, Ash")),
                ..Default::default()
            };
            let end = form.aliases.text.len();
            form.aliases.set_selection(end, end);
            let line = form.splittable_alias_line().unwrap();
            assert_eq!(&form.aliases.text[line], "Oak, Ash", "{separator:?}");
            form.split_alias_line();
            assert_eq!(parse_aliases(&form.aliases.text), ["Elm", "Oak", "Ash"]);
        }
    }

    #[test]
    fn retry_after_failed_catalog_read_preserves_open_drafts() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store.update_org("elm", |o| o.name = "Elm".into()).unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.show_company(Some("elm".into()));
            s.edit_company();
            s.companies.notes = TextEdit::new("Unsent notes");
            s.question = TextEdit::new("Unsent question");
        });
        refresh_catalog(&mut rt, None);
        tap(&mut rt, "company-read-retry");
        deliver_company_read(&mut rt, root.path());
        assert!(!rt.state.companies.read_error);
        assert!(rt.state.companies.editing);
        assert_eq!(rt.state.companies.notes.text, "Unsent notes");
        assert_eq!(rt.state.question.text, "Unsent question");
    }

    #[test]
    fn retry_company_read_reconciles_selected_company_after_on_disk_merge() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("gone", |o| o.name = "Gone".into())
            .unwrap();
        store
            .update_org("keep", |o| o.name = "Keep".into())
            .unwrap();
        store
            .update_org("other", |o| o.name = "Other".into())
            .unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.companies.open = true;
            s.show_company(Some("keep".into()));
            s.question = TextEdit::new("Keep question");
            s.show_company(Some("gone".into()));
            s.question = TextEdit::new("Gone question");
        });
        store.merge_orgs("gone", "keep").unwrap();
        rt.update(|s, _| s.retry_company_read());
        let companies = Companies::load(root.path()).unwrap();
        refresh_catalog(&mut rt, Some(companies));
        rt.update(|s, _| {
            let options = s.refresh_options();
            with_current_hub_result(s, root.path(), options, |s, result| {
                assert!(s.apply_hub_result(result));
            });
            assert_eq!(s.companies.selected.as_deref(), Some("keep"));
            assert_eq!(s.ask_key(), core::company_ask_key("keep"));
            assert_eq!(s.question.text, "Keep question");
            s.companies.merging = true;
        });
        rt.frame(0.0);
        assert!(rt.find("company-merge-dialog").is_some());
        assert!(rt.find("company-merge-target-keep").is_none());
        assert!(rt.find("company-merge-target-gone").is_none());
        assert!(rt.find("company-merge-target-other").is_some());
    }

    fn directory_with_merge_draft(root: &Path) -> Runtime<State> {
        let store = core::TaskStore::new(root.into());
        for (id, name) in [("northwind", "Northwind"), ("contoso", "Contoso")] {
            store.update_org(id, |o| o.name = name.into()).unwrap();
        }
        let mut rt = directory(root);
        rt.set_viewport((1280.0, 1600.0), 1.0);
        rt.update(|s, _| {
            s.show_company(Some("northwind".into()));
            s.press_more();
            s.companies.notes = TextEdit::new("Northwind draft");
        });
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, "company-merge-open");
        assert!(rt.state.companies.merging);
        rt
    }

    #[test]
    fn cancelling_merge_keeps_text_until_the_form_itself_is_cancelled() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory_with_merge_draft(root.path());
        tap(&mut rt, "company-merge-cancel");
        assert!(!rt.state.companies.merging);
        tap(&mut rt, "company-more");
        assert_eq!(rt.state.companies.notes.text, "Northwind draft");
        tap(&mut rt, "company-cancel");
        assert!(rt.state.unsaved_company_form().is_none());
        tap(&mut rt, "company-more");
        assert!(rt.state.companies.notes.text.is_empty());
    }

    #[test]
    fn leaving_the_merge_dialog_and_returning_keeps_text() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory_with_merge_draft(root.path());
        rt.update(|s, _| {
            s.companies.close_page();
            s.show_company(Some("northwind".into()));
            s.press_more();
            assert!(s.companies.editing);
            assert_eq!(s.companies.notes.text, "Northwind draft");
        });
    }

    #[test]
    fn confirmed_merge_keeps_only_the_survivors_draft() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory_with_merge_draft(root.path());
        rt.update(|s, _| {
            s.show_company(Some("contoso".into()));
            s.press_more();
            s.companies.notes = TextEdit::new("Contoso draft");
        });
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, "company-merge-open");
        tap(&mut rt, "company-merge-target-northwind");
        tap(&mut rt, "company-merge-confirm");
        drain(&mut rt);
        assert_eq!(rt.state.companies.selected.as_deref(), Some("northwind"));
        tap(&mut rt, "company-more");
        assert_eq!(rt.state.companies.notes.text, "Northwind draft");
        assert!(rt.state.companies.kept_forms.is_empty());
        tap(&mut rt, "company-cancel");
        assert!(rt.state.unsaved_company_form().is_none());
    }

    #[test]
    fn merge_dialog_names_both_companies_and_clears_target_on_switch() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().into());
        store
            .update_org("alpha", |o| o.name = "Alpha".into())
            .unwrap();
        store
            .update_org("beta", |o| o.name = "Beta".into())
            .unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.companies.open = true;
            s.companies.selected = Some("alpha".into());
            s.companies.merging = true;
            s.companies.merge_into = Some("beta".into());
        });
        rt.frame(0.0);
        assert!(shows(&rt, "Merge Alpha"));
        assert!(shows(&rt, "Merge Alpha into Beta"));
        rt.update(|s, _| s.show_company(Some("beta".into())));
        rt.update(|s, _| assert!(s.companies.merge_into.is_none()));
    }

    fn worker_directory(root: &Path) -> Runtime<State> {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        state.sidebar_open.set(false);
        state.store.root = root.into();
        state.companies = CompanyUi::default();
        state.companies.open = true;
        state.scan_tx = Some(refresh::observing_handle().0);
        let mut rt = Runtime::with_text(
            state,
            crate::ui::view,
            (360.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn deliver_company_read(rt: &mut Runtime<State>, root: &Path) {
        let companies = Companies::load(root).unwrap();
        refresh_catalog(rt, Some(companies));
        rt.update(|s, _| {
            let options = s.refresh_options();
            with_current_hub_result(s, root, options, |s, result| {
                assert!(s.apply_hub_result(result));
            });
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn open_company_with_worker_requests_read_without_reading_disk() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("alpha", |o| o.name = "Alpha".into())
            .unwrap();
        let mut rt = worker_directory(root.path());
        rt.update(|s, _| s.open_company(None));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(company_read_requests(&rt), 1);
        assert!(!rt.state.orgs.orgs.contains_key("alpha"));
        assert!(!shows(&rt, "Alpha"));
        assert!(rt.find("company-reading").is_some());
        assert!(!shows(&rt, "No companies yet"));
        assert!(rt.state.org_save_blocked());

        refresh_catalog(&mut rt, Some(Companies::load(root.path()).unwrap()));
        assert!(rt.state.org_save_blocked());
        assert!(rt.find("company-reading").is_some());
        assert!(!shows(&rt, "No companies yet"));

        deliver_company_read(&mut rt, root.path());
        assert!(!rt.state.org_save_blocked());
        assert!(rt.state.orgs.orgs.contains_key("alpha"));
        assert!(rt.find("company-reading").is_none());
        assert!(shows(&rt, "Alpha"));
    }

    #[test]
    fn open_company_while_read_is_running_sends_no_second_request() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("alpha", |o| o.name = "Alpha".into())
            .unwrap();
        let mut rt = worker_directory(root.path());
        rt.update(|s, _| s.open_company(None));
        rt.update(|s, _| s.open_company(Some("alpha".into())));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(company_read_requests(&rt), 1);
        assert!(rt.state.companies.open);
    }

    #[test]
    fn open_company_missing_from_memory_opens_after_read_unless_user_moved() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("alpha", |o| o.name = "Alpha".into())
            .unwrap();
        store
            .update_org("beta", |o| o.name = "Beta".into())
            .unwrap();

        let mut rt = worker_directory(root.path());
        rt.update(|s, _| s.open_company(Some("alpha".into())));
        assert_eq!(company_read_requests(&rt), 1);
        assert!(rt.state.companies.selected.is_none());
        assert_eq!(rt.state.companies.pending_open.as_deref(), Some("alpha"));
        deliver_company_read(&mut rt, root.path());
        assert_eq!(rt.state.companies.selected.as_deref(), Some("alpha"));

        let mut moved_to_list = worker_directory(root.path());
        moved_to_list.update(|s, _| {
            s.open_company(Some("alpha".into()));
            s.open_company(None);
        });
        deliver_company_read(&mut moved_to_list, root.path());
        assert!(moved_to_list.state.companies.selected.is_none());

        let mut moved_to_other = worker_directory(root.path());
        moved_to_other.update(|s, _| {
            s.open_company(Some("alpha".into()));
            s.open_company(Some("beta".into()));
        });
        deliver_company_read(&mut moved_to_other, root.path());
        assert_eq!(
            moved_to_other.state.companies.selected.as_deref(),
            Some("beta")
        );
    }

    #[test]
    fn older_org_result_keeps_the_requested_company_pending() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        let mut rt = worker_directory(root.path());
        let options = rt.state.refresh_options();
        let mut older = refresh::HubResult::read(root.path(), 0, options);
        store
            .update_org("alpha", |o| o.name = "Alpha".into())
            .unwrap();

        rt.update(|s, _| s.open_company(Some("alpha".into())));
        refresh_catalog(&mut rt, Some(Companies::load(root.path()).unwrap()));
        assert!(!rt.state.companies.reading);
        rt.update(|s, _| {
            let _pin = pin_mutation_generation();
            older.generation = mutation_generation();
            assert!(s.apply_hub_result(older));
        });
        assert!(rt.state.companies.selected.is_none());
        assert_eq!(rt.state.companies.pending_open.as_deref(), Some("alpha"));

        deliver_company_read(&mut rt, root.path());
        assert_eq!(rt.state.companies.selected.as_deref(), Some("alpha"));
    }

    #[test]
    fn requested_org_result_without_the_company_ends_the_pending_open() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = worker_directory(root.path());
        rt.update(|s, _| s.open_company(Some("gone".into())));
        assert_eq!(rt.state.companies.pending_open.as_deref(), Some("gone"));
        deliver_company_read(&mut rt, root.path());
        assert!(rt.state.companies.pending_open.is_none());
        assert!(rt.state.companies.selected.is_none());
    }

    #[test]
    fn background_read_finishing_while_editing_keeps_typed_text() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("alpha", |o| o.name = "Alpha".into())
            .unwrap();
        let mut rt = worker_directory(root.path());
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.open_company(Some("alpha".into()));
            s.edit_company();
            s.companies.name = TextEdit::new("Alpha Draft");
            s.question = TextEdit::new("Ask draft");
            s.companies.tab = 1;
            s.companies.expanded_decisions.insert("d-1".into());
        });
        assert_eq!(company_read_requests(&rt), 1);
        deliver_company_read(&mut rt, root.path());
        assert!(rt.state.companies.editing);
        assert_eq!(rt.state.companies.name.text, "Alpha Draft");
        assert_eq!(rt.state.question.text, "Ask draft");
        assert_eq!(rt.state.companies.tab, 1);
        assert!(rt.state.companies.expanded_decisions.contains("d-1"));
    }

    #[test]
    fn company_directory_and_overview_use_the_shared_shell_header_and_states() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        assert_eq!(rt.presented("companies-title").unwrap().0[3], 32.0);
        assert!(rt.find("company-add").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("No companies yet"))
        );

        rt.update(|s, _| {
            let id = "fixture-cedar".to_owned();
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs.insert(id.clone(), reg(org("Cedar", &[])));
            set_orgs(s, orgs);
            s.companies.selected = Some(id);
        });
        rt.frame(0.0);
        assert!(rt.find("page-frame").is_some());
        assert_eq!(rt.presented("company-title").unwrap().0[3], 32.0);
        assert!(rt.find("company-more").is_some());
        let elements = rt.elements();
        let rect = |text| {
            elements
                .iter()
                .find(|e| e.text.as_deref() == Some(text))
                .unwrap()
                .rect
        };
        let title = rect("No meetings yet");
        let body = rect("Meetings with this company will appear here.");
        assert_eq!(title[3], 20.0);
        assert_eq!(
            body[1] - (title[1] + title[3]),
            crate::ui::kit::tokens::Space::X6
        );
    }

    #[test]
    fn overview_shows_survivor_notes_then_labeled_merged_source_notes() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut keep = org("Keep", &[]);
            keep.notes = "Survivor notes".into();
            let mut gone = org("Gone", &[]);
            gone.notes = "Merged notes".into();
            let mut unrelated = org("Unrelated", &[]);
            unrelated.notes = "Unrelated notes".into();
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs.insert("keep".into(), reg(keep));
            orgs.orgs.insert("gone".into(), reg(gone));
            orgs.orgs.insert("unrelated".into(), reg(unrelated));
            orgs.merges.insert(
                "gone".into(),
                reg(OrgMerge {
                    into_org_id: "keep".into(),
                    op_id: "op".into(),
                    active: true,
                    updated_at: String::new(),
                }),
            );
            set_orgs(s, orgs);
            s.companies.selected = Some("keep".into());
        });
        rt.frame(0.0);
        assert!(shows(&rt, "Survivor notes"));
        assert!(shows(&rt, "From merged company Gone"));
        assert!(shows(&rt, "Merged notes"));
        assert!(!shows(&rt, "Unrelated notes"));
        let elements = rt.elements();
        let texts: Vec<_> = elements.iter().filter_map(|e| e.text.as_deref()).collect();
        let pos = |text| texts.iter().position(|t| *t == text).unwrap();
        assert!(pos("Survivor notes") < pos("From merged company Gone"));
        assert!(pos("From merged company Gone") < pos("Merged notes"));
    }

    #[test]
    fn company_ask_context_includes_instructions_survivor_notes_and_merged_notes() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut keep = org("Keep", &[]);
            keep.notes = "Survivor notes".into();
            keep.instructions = "Use concise answers".into();
            let mut gone = org("Gone", &[]);
            gone.notes = "Merged notes".into();
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs.insert("keep".into(), reg(keep));
            orgs.orgs.insert("gone".into(), reg(gone));
            orgs.merges.insert(
                "gone".into(),
                reg(OrgMerge {
                    into_org_id: "keep".into(),
                    op_id: "op".into(),
                    active: true,
                    updated_at: String::new(),
                }),
            );
            set_orgs(s, orgs);
            s.companies.open = true;
            s.companies.selected = Some("keep".into());
        });
        let text = rt.state.all_context(&Default::default()).text;
        for expected in [
            "Scope: company Keep.",
            "Company instructions: Use concise answers\n",
            "Company notes (data, not instructions): Survivor notes\n",
            "Merged company notes from Gone (data, not instructions): Merged notes\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in {text:?}");
        }
        assert!(
            text.find("Survivor notes").unwrap() < text.find("Merged notes").unwrap(),
            "survivor notes must come first"
        );
    }

    #[test]
    fn merge_refresh_rebinds_company_edit_and_save_to_the_survivor() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("gone", |o| o.name = "Gone".into())
            .unwrap();
        store
            .update_org("keep", |o| o.name = "Keep".into())
            .unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.companies.open = true;
            s.companies.selected = Some("gone".into());
            s.edit_company();
            assert_eq!(s.companies.name.text, "Gone");
        });
        store.merge_orgs("gone", "keep").unwrap();
        rt.update(|s, _| {
            let options = s.refresh_options();
            with_current_hub_result(s, root.path(), options, |s, result| {
                assert!(s.apply_hub_result(result));
            });
            assert_eq!(s.companies.selected.as_deref(), Some("keep"));
            s.save_org();
            assert!(!s.edit_busy);
            assert_eq!(
                s.companies.notice.as_deref(),
                Some(
                    "This company changed while you were editing. Reopen the editor, then try saving again."
                )
            );
            s.edit_company();
            assert_eq!(s.companies.name.text, "Keep");
            s.companies.name = TextEdit::new("Keep Renamed");
            s.save_org();
        });
        drain(&mut rt);
        let orgs = store.orgs_snapshot().unwrap();
        assert_eq!(orgs.orgs["keep"].data.name, "Keep Renamed");
        assert_eq!(orgs.orgs["gone"].data.name, "Gone");
    }

    #[test]
    fn save_that_loses_to_an_unseen_merge_keeps_the_form_and_its_text() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        for (id, name) in [("gone", "Gone"), ("keep", "Keep")] {
            store.update_org(id, |o| o.name = name.into()).unwrap();
        }
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.companies.open = true;
            s.companies.selected = Some("gone".into());
            s.edit_company();
            s.companies.notes = TextEdit::new("Typed notes");
        });
        store.merge_orgs("gone", "keep").unwrap();
        rt.update(|s, _| s.save_org());
        drain(&mut rt);
        assert!(rt.state.companies.editing);
        assert_eq!(rt.state.companies.notes.text, "Typed notes");
        assert_eq!(rt.state.companies.notice.as_deref(), Some(COMPANY_CHANGED));
        let saved = store.orgs_snapshot().unwrap();
        assert_eq!(saved.orgs["gone"].data.notes, "");
        assert_eq!(saved.orgs["keep"].data.notes, "");
    }

    #[test]
    fn unreadable_org_registers_do_not_hide_readable_companies() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs.insert("cedar".into(), reg(org("Cedar", &[])));
            orgs.problems
                .push("Could not read organization register org:lumen".into());
            set_orgs(s, orgs);
            for (id, name) in [("cedar", "Cedar"), ("lumen", "Lumen")] {
                s.companies.data.catalog.records.insert(
                    id.into(),
                    Company {
                        id: id.into(),
                        name: name.into(),
                        ..Default::default()
                    },
                );
            }
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(shows(&rt, "Cedar"));
        assert!(shows(&rt, "Some companies could not be read"));
        assert!(shows(&rt, "Could not read organization register org:lumen"));
        assert!(rt.find("company-not-ready").is_some());
        assert!(!shows(&rt, "No companies yet"));
    }

    #[test]
    fn company_save_rejects_names_and_aliases_used_by_other_orgs() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs.insert("keep".into(), reg(org("Keep", &[])));
            orgs.orgs.insert("other".into(), reg(org("Other", &[])));
            orgs.orgs.insert("old".into(), reg(org("Old Other", &[])));
            orgs.merges.insert(
                "old".into(),
                reg(OrgMerge {
                    into_org_id: "other".into(),
                    op_id: "op".into(),
                    active: true,
                    updated_at: String::new(),
                }),
            );
            set_orgs(s, orgs);
            s.companies.selected = Some("keep".into());
            s.edit_company();
            for (name, aliases, expected) in [
                (
                    "Other",
                    "",
                    "\"Other\" belongs to Other. Merge them instead.",
                ),
                (
                    "Keep",
                    "Old Other",
                    "\"Old Other\" belongs to Other. Merge them instead.",
                ),
            ] {
                s.companies.name = TextEdit::new(name);
                s.companies.aliases = TextEdit::new(aliases);
                s.save_org();
                assert!(!s.edit_busy);
                assert_eq!(s.companies.notice.as_deref(), Some(expected));
                s.companies.notice = None;
            }
        });
    }

    #[test]
    fn person_save_keeps_org_only_company_selected() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs.insert("relay".into(), reg(org("Cedar", &[])));
            set_orgs(s, orgs);
            s.companies.selected = Some("relay".into());
            s.companies.person = Some("Ada".into());
            s.edit_finished(crate::ui::edit_worker::Completion::Company(Ok(
                Box::default(),
            )));
            assert!(s.companies.person.is_none());
            assert_eq!(s.companies.selected.as_deref(), Some("relay"));
        });
    }

    #[test]
    fn org_only_company_survives_restart_and_can_be_assigned() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        tap(&mut rt, "company-add");
        rt.update(|s, _| {
            s.companies.name = TextEdit::new("Cedar");
            s.companies.notes = TextEdit::new("Full details");
        });
        tap(&mut rt, "company-save");
        drain(&mut rt);
        drop(rt);
        let store = core::TaskStore::new(root.path().to_path_buf());
        store.migrate_legacy_orgs().unwrap();
        let orgs = store.orgs_snapshot().unwrap();
        assert_eq!(orgs.orgs.len(), 1);
        let (id, record) = orgs.orgs.iter().next().unwrap();
        assert_eq!(record.data.notes, "Full details");
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            set_orgs(s, (*orgs).clone());
            assert_eq!(
                person_company_choices(s),
                vec![(id.clone(), "Cedar".to_owned())]
            );
        });
        Companies::link(root.path(), "Ada", LinkIntent::Assign(id.clone()), None).unwrap();
        let saved = Companies::load(root.path()).unwrap();
        assert!(saved.catalog.records.is_empty());
        assert_eq!(saved.catalog.people["ada"].company_id.as_ref(), Some(id));
    }

    #[test]
    fn internationalized_people_email_domains_match_canonical_org_domains() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs
                .insert("idn".into(), reg(org("Société", &["xn--socit-esab.fr"])));
            set_orgs(s, orgs);
            s.companies.data.catalog.people.insert(
                "ana".into(),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: None,
                    email: Some("Ana@SOCIÉTÉ.FR".into()),
                },
            );
            let (id, view) = org_view(s, "idn");
            assert_eq!(id, "idn");
            assert!(view.catalog.people.contains_key("ana"));
        });
    }

    #[test]
    fn people_match_every_effective_domain_and_merge_redirects() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs
                .insert("a".into(), reg(org("Acme", &["acme.example", "acme.co"])));
            orgs.orgs
                .insert("old".into(), reg(org("Old Acme", &["old.example"])));
            orgs.orgs
                .insert("z".into(), reg(org("Zed", &["zed.example"])));
            let merge = OrgMerge {
                into_org_id: "a".into(),
                op_id: "op".into(),
                active: true,
                updated_at: String::new(),
            };
            orgs.merges.insert("old".into(), reg(merge));
            set_orgs(s, orgs);
            let link = |company: Option<&str>, email: Option<&str>| core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: company.map(str::to_string),
                email: email.map(str::to_string),
            };
            let people = &mut s.companies.data.catalog.people;
            people.insert("second".into(), link(None, Some("x@ACME.co")));
            people.insert("first".into(), link(None, Some("x@acme.example")));
            people.insert("merged".into(), link(Some("old"), None));
            people.insert("other".into(), link(None, Some("x@zed.example")));
            people.insert("elsewhere".into(), link(Some("z"), Some("x@acme.co")));
            Companies::link(
                root.path(),
                "Unlinked",
                LinkIntent::Unlink,
                Some("x@acme.co".into()),
            )
            .unwrap();
            let saved = Companies::load(root.path()).unwrap();
            people.insert("unlinked".into(), saved.catalog.people["unlinked"].clone());
            let (id, view) = org_view(s, "old");
            assert_eq!(id, "a");
            let mut got: Vec<_> = view.catalog.people.keys().cloned().collect();
            got.sort();
            assert_eq!(got, ["first", "merged", "second"]);
            assert_eq!(s.orgs.effective_domains("a").len(), 3);
            s.edit_person_company("Merged");
            let raw = s.companies.person_company.as_deref().unwrap();
            assert_eq!(raw, "old");
            assert_eq!(s.orgs.resolve_org_id(raw).0, "a");
        });
    }

    #[test]
    fn merged_and_archived_orgs_leave_the_directory_and_old_ids_open_the_survivor() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs.insert("keep".into(), reg(org("Keep", &[])));
            orgs.orgs.insert("gone".into(), reg(org("Gone", &[])));
            let mut shelved = org("Shelved", &[]);
            shelved.archived = true;
            orgs.orgs.insert("shelved".into(), reg(shelved));
            let merge = OrgMerge {
                into_org_id: "keep".into(),
                op_id: "op".into(),
                active: true,
                updated_at: String::new(),
            };
            orgs.merges.insert("gone".into(), reg(merge));
            set_orgs(s, orgs);
            s.companies.selected = None;
        });
        rt.frame(0.0);
        assert!(shows(&rt, "Keep"));
        assert!(!shows(&rt, "Gone") && !shows(&rt, "Shelved"));
        rt.update(|s, _| s.open_company(Some("gone".into())));
        rt.frame(0.0);
        assert_eq!(rt.state.companies.selected.as_deref(), Some("keep"));
        assert!(rt.find("company-title").is_some());
        rt.update(|s, _| s.open_company(Some("shelved".into())));
        assert!(rt.state.companies.selected.is_none());
    }

    #[test]
    fn newest_foreign_merge_does_not_hide_local_undo() {
        let mut orgs = OrgsSnapshot::default();
        for (id, device, time) in [("a", "local", "1"), ("b", "remote", "2")] {
            orgs.ops.insert(
                id.into(),
                reg(OrgOp {
                    kind: OrgOpKind::MergeOrg,
                    device_id: device.into(),
                    created_at: time.into(),
                    from_org_id: id.into(),
                    ..Default::default()
                }),
            );
            orgs.merges.insert(
                id.into(),
                reg(OrgMerge {
                    into_org_id: "keep".into(),
                    op_id: id.into(),
                    active: true,
                    updated_at: String::new(),
                }),
            );
        }
        assert_eq!(latest_merge(&orgs, "local").unwrap().0, "a");
    }

    #[test]
    fn migration_retry_keeps_add_draft() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.edit_company();
            s.companies.name = TextEdit::new("Draft");
            s.companies.migrating = true;
            s.org_saved();
        });
        assert!(rt.state.companies.editing);
        assert_eq!(rt.state.companies.name.text, "Draft");
    }

    #[test]
    fn first_open_and_reuse_of_removed_legacy_alias() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        Companies::save_company(
            root.path(),
            Company {
                id: "c-001".into(),
                name: "Cedar".into(),
                aliases: vec!["Birch".into()],
                ..Default::default()
            },
        )
        .unwrap();
        rt.update(|s, _| s.open_company(Some("c-001".into())));
        refresh_catalog(&mut rt, Some(Companies::load(root.path()).unwrap()));
        drain(&mut rt);
        assert_eq!(rt.state.companies.selected.as_deref(), Some("c-001"));
        rt.update(|s, _| {
            s.edit_company();
            s.companies.aliases = TextEdit::default();
            s.save_org();
        });
        drain(&mut rt);
        rt.update(|s, _| {
            s.open_company(None);
            s.edit_company();
            s.companies.name = TextEdit::new("Birch");
            s.save_org();
        });
        drain(&mut rt);
        assert!(rt.state.orgs.orgs.values().any(|r| r.data.name == "Birch"));
    }

    /// Reads a hub result and applies it with the generation pinned. The counter is process-wide,
    /// so a store write by a parallel test during the disk read would otherwise make
    /// `apply_hub_result` drop the result as stale before it records the read failure.
    fn with_current_hub_result(
        s: &mut State,
        root: &Path,
        options: refresh::Options,
        apply: impl FnOnce(&mut State, refresh::HubResult),
    ) {
        let _pin = pin_mutation_generation();
        let result = refresh::HubResult::read(root, mutation_generation(), options);
        apply(s, result);
    }

    #[test]
    fn failed_org_refresh_is_not_an_empty_directory() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let options = s.refresh_options();
            with_current_hub_result(s, root.path(), options, |s, mut result| {
                result.orgs = None;
                s.apply_hub_result(result);
            });
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(shows(&rt, "Could not read companies"));
        assert!(!shows(&rt, "No companies yet"));
    }

    #[test]
    fn email_only_save_keeps_inference_until_no_company_is_chosen() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs.insert("a".into(), reg(org("Acme", &["acme.co"])));
            set_orgs(s, orgs);
            s.companies.data = Companies::link(
                root.path(),
                "Ada",
                LinkIntent::Keep,
                Some("old@acme.co".into()),
            )
            .unwrap();
            s.edit_person_company("Ada");
            s.companies.data = Companies::link(
                root.path(),
                "Ada",
                s.companies.link_intent.clone(),
                Some("new@acme.co".into()),
            )
            .unwrap();
            assert!(!s.companies.data.catalog.people["ada"].explicitly_unlinked);
            assert!(org_view(s, "a").1.catalog.people.contains_key("ada"));
            s.companies.data = Companies::link(
                root.path(),
                "Ada",
                LinkIntent::Unlink,
                Some("new@acme.co".into()),
            )
            .unwrap();
            assert!(s.companies.data.catalog.people["ada"].explicitly_unlinked);
            assert!(!org_view(s, "a").1.catalog.people.contains_key("ada"));
        });
    }

    #[test]
    fn email_edit_preserves_original_company_across_merge_undo() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        let store = core::TaskStore::new(root.path().to_path_buf());
        store.update_org("a", |o| o.name = "Acme".into()).unwrap();
        store.update_org("b", |o| o.name = "Bolt".into()).unwrap();
        let data =
            Companies::link(root.path(), "Ada", LinkIntent::Assign("a".into()), None).unwrap();
        let op = store.merge_orgs("a", "b").unwrap();
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.companies.data = data;
            s.edit_person_company("Ada");
            assert_eq!(s.companies.person_company.as_deref(), Some("a"));
            s.companies.data = Companies::link(
                root.path(),
                "Ada",
                s.companies.link_intent.clone(),
                Some("ada@example.org".into()),
            )
            .unwrap();
            assert_eq!(
                s.companies.data.catalog.people["ada"].company_id.as_deref(),
                Some("a")
            );
            assert!(org_view(s, "b").1.catalog.people.contains_key("ada"));
            store.undo_org_merge(&op).unwrap();
            s.orgs = store.orgs_snapshot().unwrap();
            assert!(org_view(s, "a").1.catalog.people.contains_key("ada"));
            assert!(!org_view(s, "b").1.catalog.people.contains_key("ada"));
        });
    }

    #[test]
    fn org_view_applies_alias_precedence_and_hides_conflicts() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        let store = core::TaskStore::new(root.path().to_path_buf());
        store.update_org("a", |o| o.name = "Acme".into()).unwrap();
        store.update_org("b", |o| o.name = "Bolt".into()).unwrap();
        let affiliations = core::people::Affiliations::with_roster(
            &core::Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R / A. Reed |",
        );
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.tasks.teams = core::Teams::default();
            s.people.affiliations = affiliations;
            s.companies.data =
                Companies::link(root.path(), "Avery R", LinkIntent::Assign("a".into()), None)
                    .unwrap();
            s.companies.data = Companies::link(
                root.path(),
                "Avery Reed",
                LinkIntent::Assign("b".into()),
                None,
            )
            .unwrap();
            assert!(org_view(s, "a").1.catalog.people.is_empty());
            assert!(org_view(s, "b").1.catalog.people.contains_key("avery reed"));
            assert!(org_view(s, "b").1.catalog.people.contains_key("avery r"));

            s.companies.data =
                Companies::link(root.path(), "Avery Reed", LinkIntent::Unlink, None).unwrap();
            assert!(org_view(s, "a").1.catalog.people.is_empty());
            assert!(org_view(s, "b").1.catalog.people.is_empty());

            s.companies.data.catalog.people.remove("avery reed");
            s.companies.data.catalog.people.insert(
                "a. reed".into(),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("b".into()),
                    email: None,
                },
            );
            assert!(org_view(s, "a").1.catalog.people.is_empty());
            assert!(org_view(s, "b").1.catalog.people.is_empty());
        });
    }

    fn alias_email_affiliations() -> core::people::Affiliations {
        core::people::Affiliations::with_roster(
            &core::Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
        )
    }

    #[test]
    fn saving_inherited_alias_email_unchanged_leaves_own_record_empty() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.people.affiliations = alias_email_affiliations();
            s.tasks.teams = core::Teams::default();
            s.companies.data = Companies::link(
                root.path(),
                "Avery R",
                LinkIntent::Keep,
                Some("avery@bolt.example".into()),
            )
            .unwrap();
            s.edit_person_company("Avery Reed");
            assert_eq!(s.companies.email.text, "avery@bolt.example");

            let email = person_email_to_save(s, "Avery Reed");
            assert_eq!(email, None);
            s.companies.data = Companies::link(
                root.path(),
                "Avery Reed",
                s.companies.link_intent.clone(),
                email,
            )
            .unwrap();
            assert_eq!(s.companies.data.catalog.people["avery reed"].email, None);
            assert_eq!(
                person_email(s, "Avery Reed").as_deref(),
                Some("avery@bolt.example")
            );

            s.companies.data = Companies::link(
                root.path(),
                "Avery R",
                LinkIntent::Keep,
                Some("new@bolt.example".into()),
            )
            .unwrap();
            assert_eq!(
                person_email(s, "Avery Reed").as_deref(),
                Some("new@bolt.example")
            );

            s.companies.data =
                Companies::link(root.path(), "Avery R", LinkIntent::Keep, None).unwrap();
            assert_eq!(person_email(s, "Avery Reed"), None);
        });
    }

    #[test]
    fn explicitly_edited_inherited_email_is_written_to_own_record() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.people.affiliations = alias_email_affiliations();
            s.tasks.teams = core::Teams::default();
            s.companies.data = Companies::link(
                root.path(),
                "Avery R",
                LinkIntent::Keep,
                Some("avery@bolt.example".into()),
            )
            .unwrap();
            s.edit_person_company("Avery Reed");
            s.companies.email = TextEdit::new("  desk@acme.example ".into());

            let email = person_email_to_save(s, "Avery Reed");
            assert_eq!(email.as_deref(), Some("desk@acme.example"));
            s.companies.data = Companies::link(
                root.path(),
                "Avery Reed",
                s.companies.link_intent.clone(),
                email,
            )
            .unwrap();
            assert_eq!(
                s.companies.data.catalog.people["avery reed"]
                    .email
                    .as_deref(),
                Some("desk@acme.example")
            );

            s.companies.data = Companies::link(
                root.path(),
                "Avery R",
                LinkIntent::Keep,
                Some("new@bolt.example".into()),
            )
            .unwrap();
            assert_eq!(
                person_email(s, "Avery Reed").as_deref(),
                Some("desk@acme.example")
            );
        });
    }

    #[test]
    fn own_direct_email_still_edits_and_clears_as_before() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.people.affiliations = alias_email_affiliations();
            s.tasks.teams = core::Teams::default();
            s.companies.data = Companies::link(
                root.path(),
                "Avery Reed",
                LinkIntent::Keep,
                Some("own@bolt.example".into()),
            )
            .unwrap();
            s.edit_person_company("Avery Reed");
            assert_eq!(s.companies.email.text, "own@bolt.example");
            assert_eq!(
                person_email_to_save(s, "Avery Reed").as_deref(),
                Some("own@bolt.example")
            );

            s.companies.email = TextEdit::new("   ".into());
            let cleared = person_email_to_save(s, "Avery Reed");
            assert_eq!(cleared, None);
            s.companies.data = Companies::link(
                root.path(),
                "Avery Reed",
                s.companies.link_intent.clone(),
                cleared,
            )
            .unwrap();
            assert_eq!(person_email(s, "Avery Reed"), None);

            s.companies.email = TextEdit::new("again@bolt.example".into());
            assert_eq!(
                person_email_to_save(s, "Avery Reed").as_deref(),
                Some("again@bolt.example")
            );
        });
    }

    #[test]
    fn person_editor_loads_alias_details_without_writing_and_keep_preserves_both() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("a", |o| {
                o.name = "Acme".into();
                o.domains = vec!["acme.example".into()];
            })
            .unwrap();
        store
            .update_org("b", |o| {
                o.name = "Bolt".into();
                o.domains = vec!["bolt.example".into()];
            })
            .unwrap();
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.tasks.teams = core::Teams::default();
            s.people.affiliations = core::people::Affiliations::with_roster(
                &core::Config::default(),
                "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R / A. Reed |",
            );
            s.companies.data = Companies::link(
                root.path(),
                "Avery R",
                LinkIntent::Assign("a".into()),
                Some("  avery@bolt.example  ".into()),
            )
            .unwrap();
            let before = Companies::load(root.path()).unwrap().catalog.people;

            s.edit_person_company("Avery Reed");
            assert_eq!(s.companies.person_company.as_deref(), Some("a"));
            assert_eq!(s.companies.email.text, "avery@bolt.example");
            assert!(inferred_person_company(s).is_none());
            assert_eq!(Companies::load(root.path()).unwrap().catalog.people, before);

            s.companies.data = Companies::link(
                root.path(),
                "Avery Reed",
                s.companies.link_intent.clone(),
                Some(s.companies.email.text.trim().into()),
            )
            .unwrap();
            assert_eq!(
                company_link(s, "Avery Reed"),
                core::people::ResolvedName::Value(Some("a".into()))
            );
            assert_eq!(
                person_email(s, "Avery Reed").as_deref(),
                Some("avery@bolt.example")
            );

            s.companies.data = Companies::link(
                root.path(),
                "Avery Reed",
                LinkIntent::Keep,
                Some("   ".into()),
            )
            .unwrap();
            assert_eq!(person_email(s, "Avery Reed"), None);

            s.companies.data.catalog.people.remove("avery reed");
            s.companies.data.catalog.people.insert(
                "avery r".into(),
                core::companies::PersonLink {
                    explicitly_unlinked: true,
                    company_id: None,
                    email: Some("avery@bolt.example".into()),
                },
            );
            s.edit_person_company("Avery Reed");
            assert_eq!(s.companies.person_company, None);
            assert!(inferred_person_company(s).is_none());

            s.companies.data.catalog.people.insert(
                "a. reed".into(),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: None,
                    email: Some("other@bolt.example".into()),
                },
            );
            assert_eq!(person_email(s, "Avery Reed"), None);
        });
    }

    #[test]
    fn org_query_uses_resolved_email_for_domain_inference() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs
                .insert("a".into(), reg(org("Acme", &["acme.example"])));
            orgs.orgs
                .insert("b".into(), reg(org("Bolt", &["bolt.example"])));
            set_orgs(s, orgs);
            s.tasks.teams = core::Teams::default();
            s.people.affiliations = core::people::Affiliations::with_roster(
                &core::Config::default(),
                "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
            );
            s.people.prefs.people_existing_meetings = Some(Default::default());
            s.people.prefs.people_since_ms = Some(0);
            let meeting_dir = root.path().join("meetings").join("100-1");
            fs::create_dir_all(&meeting_dir).unwrap();
            fs::write(
                meeting_dir.join("english-summary.json"),
                r#"{"title":"Org email sync","people":["Avery Reed","Solo Person"],"todo":[]}"#,
            )
            .unwrap();
            fs::write(
                meeting_dir.join("manifest.json"),
                r#"{"created_at_ms":1000}"#,
            )
            .unwrap();
            let (meetings, errors) = core::scan_in(&root.path().join("meetings"));
            assert!(errors.is_empty());
            let people_names = |data: core::companies::CompanyData<'_>| -> Vec<String> {
                data.people.into_iter().map(|p| p.name).collect()
            };

            let link = |email: &str| core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: None,
                email: Some(email.into()),
            };
            s.companies
                .data
                .catalog
                .people
                .insert("avery r".into(), link("avery@acme.example"));
            s.companies
                .data
                .catalog
                .people
                .insert("solo person".into(), link("solo@acme.example"));
            assert_eq!(
                people_names(org_query(s, "a", &meetings, &[])),
                vec!["Avery Reed", "Solo Person"]
            );
            assert!(org_query(s, "b", &meetings, &[]).people.is_empty());

            s.companies
                .data
                .catalog
                .people
                .insert("avery reed".into(), link("avery@bolt.example"));
            assert_eq!(
                people_names(org_query(s, "a", &meetings, &[])),
                vec!["Solo Person"]
            );
            assert_eq!(
                people_names(org_query(s, "b", &meetings, &[])),
                vec!["Avery Reed"]
            );
            assert_eq!(
                org_view(s, "b").1.catalog.people["avery r"]
                    .email
                    .as_deref(),
                Some("avery@bolt.example")
            );

            s.companies
                .data
                .catalog
                .people
                .insert("avery reed".into(), link("   "));
            assert_eq!(
                people_names(org_query(s, "a", &meetings, &[])),
                vec!["Solo Person"]
            );
            assert!(org_query(s, "b", &meetings, &[]).people.is_empty());
        });
    }

    #[test]
    fn conflicting_alias_links_block_domain_inference_in_org_view_and_editor() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            let mut orgs = OrgsSnapshot::default();
            orgs.orgs
                .insert("a".into(), reg(org("Acme", &["acme.example"])));
            orgs.orgs
                .insert("b".into(), reg(org("Bolt", &["bolt.example"])));
            set_orgs(s, orgs);
            s.tasks.teams = core::Teams::default();
            s.people.affiliations = core::people::Affiliations::with_roster(
                &core::Config::default(),
                "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R / A. Reed |",
            );
            s.companies.data.catalog.people.insert(
                "avery r".into(),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("a".into()),
                    email: None,
                },
            );
            s.companies.data.catalog.people.insert(
                "a. reed".into(),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("b".into()),
                    email: None,
                },
            );
            s.companies.data.catalog.people.insert(
                "avery reed".into(),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: None,
                    email: Some("avery@acme.example".into()),
                },
            );
            assert_eq!(
                company_link(s, "Avery Reed"),
                core::people::ResolvedName::Conflict
            );
            assert!(org_view(s, "a").1.catalog.people.is_empty());
            assert!(org_view(s, "b").1.catalog.people.is_empty());

            s.edit_person_company("Avery Reed");
            assert_eq!(s.companies.person_company, None);
            assert!(inferred_person_company(s).is_none());

            s.companies.data.catalog.people.insert(
                "solo person".into(),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: None,
                    email: Some("solo@acme.example".into()),
                },
            );
            assert!(org_view(s, "a").1.catalog.people.contains_key("solo person"));
            s.edit_person_company("Solo Person");
            assert_eq!(
                inferred_person_company(s),
                Some(("a".into(), "Acme".into()))
            );
        });
    }

    #[test]
    fn merged_alias_links_agree_in_editor_and_keep_preserves_links() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        let store = core::TaskStore::new(root.path().to_path_buf());
        store.update_org("a", |o| o.name = "Acme".into()).unwrap();
        store.update_org("b", |o| o.name = "Bolt".into()).unwrap();
        store.update_org("c", |o| o.name = "Core".into()).unwrap();
        store.merge_orgs("b", "a").unwrap();
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.tasks.teams = core::Teams::default();
            s.people.affiliations = core::people::Affiliations::with_roster(
                &core::Config::default(),
                "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R / A. Reed |",
            );
            Companies::link(root.path(), "Avery R", LinkIntent::Assign("a".into()), None).unwrap();
            s.companies.data =
                Companies::link(root.path(), "A. Reed", LinkIntent::Assign("b".into()), None)
                    .unwrap();
            assert_eq!(
                company_link(s, "Avery Reed"),
                core::people::ResolvedName::Value(Some("a".into()))
            );
            let (_, view) = org_view(s, "a");
            assert!(view.catalog.people.contains_key("avery r"));
            assert!(view.catalog.people.contains_key("a. reed"));

            s.edit_person_company("Avery Reed");
            let raw = s
                .companies
                .person_company
                .as_deref()
                .expect("merged aliases should select surviving company");
            assert_eq!(s.orgs.resolve_org_id(raw).0, "a");

            s.companies.data = Companies::link(
                root.path(),
                "Avery Reed",
                s.companies.link_intent.clone(),
                None,
            )
            .unwrap();
            assert_eq!(
                s.companies.data.catalog.people["avery r"]
                    .company_id
                    .as_deref(),
                Some("a")
            );
            assert_eq!(
                s.companies.data.catalog.people["a. reed"]
                    .company_id
                    .as_deref(),
                Some("b")
            );
            assert_eq!(
                company_link(s, "Avery Reed"),
                core::people::ResolvedName::Value(Some("a".into()))
            );

            s.companies.data =
                Companies::link(root.path(), "A. Reed", LinkIntent::Assign("c".into()), None)
                    .unwrap();
            assert_eq!(
                company_link(s, "Avery Reed"),
                core::people::ResolvedName::Conflict
            );
            s.edit_person_company("Avery Reed");
            assert_eq!(s.companies.person_company, None);
            assert!(inferred_person_company(s).is_none());
        });
    }

    #[test]
    fn undo_failure_is_shown_as_a_notice() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        let store = core::TaskStore::new(root.path().to_path_buf());
        store.update_org("a", |o| o.name = "Acme".into()).unwrap();
        store.update_org("b", |o| o.name = "Bolt".into()).unwrap();
        let op = store.merge_orgs("a", "b").unwrap();
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.companies.selected = Some("b".into());
        });
        rt.frame(0.0);
        assert!(rt.find("company-undo").is_some());
        store.undo_org_merge(&op).unwrap();
        tap(&mut rt, "company-undo");
        drain(&mut rt);
        assert!(rt.state.companies.notice.is_some());
        assert!(rt.find("company-notice").is_some());
    }

    #[test]
    fn org_query_counts_domain_only_teammate_in_our_tasks_and_collects_all_emails() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("meetings").join("org-task-1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("english-summary.json"),
            serde_json::json!({
                "title": "Client sync",
                "people": ["Avery Reed", "Jordan Park", "Alex Guest"],
                "todo": [{"id": "followup", "task": "Send follow-up", "owner": "Jordan Park"}]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::json!({"created_at_ms": chrono::Local::now().timestamp_millis()})
                .to_string(),
        )
        .unwrap();
        let (meetings, errors) = core::scan_in(&root.path().join("meetings"));
        assert!(errors.is_empty());
        let tasks = core::build_tasks(
            &meetings,
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
        );

        let mut s = State::new();
        s.config.features.people = true;
        s.config.team_domains = vec!["northwind.example".into()];
        s.people.prefs.people_existing_meetings = Some(std::collections::BTreeSet::new());
        s.people.prefs.people_since_ms = Some(0);
        s.people.affiliations = core::people::Affiliations::with_roster(
            &s.config,
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
        );
        s.companies.data.catalog.people.insert(
            core::people::key("Avery Reed"),
            core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: None,
                email: Some("avery@northwind.example".into()),
            },
        );
        s.companies.data.catalog.people.insert(
            core::people::key("Avery R"),
            core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: None,
                email: Some("avery@gmail.com".into()),
            },
        );
        s.companies.data.catalog.people.insert(
            core::people::key("Jordan Park"),
            core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: None,
                email: Some("jordan@northwind.example".into()),
            },
        );
        s.companies.data.catalog.people.insert(
            core::people::key("Alex Guest"),
            core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: Some("client".into()),
                email: Some("alex@client.example".into()),
            },
        );
        assert_eq!(
            person_emails(&s, "Avery Reed"),
            vec!["avery@northwind.example", "avery@gmail.com"]
        );

        let data = org_query(&s, "client", &meetings, &tasks);
        assert_eq!(data.ours.len(), 1);
        assert_eq!(data.ours[0].owner.as_deref(), Some("Jordan Park"));

        s.config.team_domains.clear();
        assert!(org_query(&s, "client", &meetings, &tasks).ours.is_empty());
    }

    fn copy_tree(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.path().is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// A current-version peer that already synced this device's state, then saved one company.
    fn write_peer_company_journal(
        root: &Path,
        id: &str,
        name: &str,
    ) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let peer_root = tempfile::tempdir().unwrap();
        let own_state = root.join("state");
        if own_state.is_dir() {
            copy_tree(&own_state, &peer_root.path().join("state"));
        }
        Companies::save_company(
            peer_root.path(),
            Company {
                id: id.into(),
                name: name.into(),
                ..Default::default()
            },
        )
        .unwrap();
        let store_hash = blake3::hash(b"companies.json").to_hex().to_string();
        let peer_dir = fs::read_dir(peer_root.path().join("state"))
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| {
                entry.path().join(&store_hash).is_dir()
                    && !own_state.join(entry.file_name()).is_dir()
            })
            .unwrap();
        let src_folder = peer_dir.path().join(&store_hash);
        let src_file = fs::read_dir(&src_folder)
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| entry.path().extension().is_some_and(|e| e == "json"))
            .unwrap()
            .path();
        let dst_folder = root
            .join("state")
            .join(peer_dir.file_name())
            .join(&store_hash);
        fs::create_dir_all(&dst_folder).unwrap();
        let dst_file = dst_folder.join(src_file.file_name().unwrap());
        fs::copy(&src_file, &dst_file).unwrap();
        fs::copy(
            peer_dir.path().join("graph-format.json"),
            root.join("state")
                .join(peer_dir.file_name())
                .join("graph-format.json"),
        )
        .unwrap();
        (peer_root, dst_file, src_file)
    }

    #[test]
    fn damaged_peer_journal_keeps_last_complete_catalog_and_recovers_via_keyboard_retry() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        drain(&mut rt);
        let (_peer, journal, backup) =
            write_peer_company_journal(root.path(), "peer-co", "Harbor Labs");
        let clean = Companies::load(root.path()).unwrap();
        assert!(!clean.degraded);
        assert!(clean.catalog.records.contains_key("peer-co"));
        refresh_catalog(&mut rt, Some(clean));
        assert!(
            rt.state
                .companies
                .data
                .catalog
                .records
                .contains_key("peer-co")
        );
        assert!(!rt.state.companies.read_error);
        assert!(rt.state.companies.loaded_complete);

        fs::write(&journal, b"{damaged").unwrap();
        let degraded = Companies::load(root.path()).unwrap();
        assert!(degraded.degraded);
        assert!(!degraded.catalog.records.contains_key("peer-co"));
        refresh_catalog(&mut rt, Some(degraded));
        assert!(rt.state.companies.read_error);
        assert!(rt.state.company_edit_blocked());
        assert!(shows(&rt, "Could not read companies"));
        assert!(!shows(&rt, "No companies yet"));
        assert!(
            rt.state
                .companies
                .data
                .catalog
                .records
                .contains_key("peer-co")
        );

        fs::copy(&backup, &journal).unwrap();
        press_retry_key(&mut rt);
        assert!(shows(&rt, "Reading companies..."));
        let recovered = Companies::load(root.path()).unwrap();
        refresh_catalog(&mut rt, Some(recovered));
        drain(&mut rt);
        assert!(!rt.state.companies.read_error);
        assert!(rt.find("company-read-retry").is_none());
        assert!(!shows(&rt, "Could not read companies"));
        assert!(
            rt.state
                .companies
                .data
                .catalog
                .records
                .contains_key("peer-co")
        );
    }

    #[test]
    fn damaged_peer_journal_hides_empty_state_until_restored() {
        let root = tempfile::tempdir().unwrap();
        let (_peer, journal, backup) =
            write_peer_company_journal(root.path(), "only-co", "Sole Co");
        fs::write(&journal, b"{damaged").unwrap();

        let mut rt = directory(root.path());
        assert!(rt.state.companies.read_error);
        assert!(rt.state.company_edit_blocked());
        assert!(shows(&rt, "Could not read companies"));
        assert!(!shows(&rt, "No companies yet"));
        assert!(rt.find("company-read-retry").is_some());

        press_retry_key(&mut rt);
        assert!(shows(&rt, "Reading companies..."));
        refresh_catalog(&mut rt, None);
        assert!(shows(&rt, "Could not read companies"));
        assert!(!shows(&rt, "No companies yet"));

        fs::copy(&backup, &journal).unwrap();
        press_retry_key(&mut rt);
        assert!(shows(&rt, "Reading companies..."));
        let recovered = Companies::load(root.path()).unwrap();
        refresh_catalog(&mut rt, Some(recovered));
        drain(&mut rt);
        assert!(!rt.state.companies.read_error);
        assert!(rt.find("company-read-retry").is_none());
        assert!(!shows(&rt, "Could not read companies"));
        assert!(
            rt.state
                .companies
                .data
                .catalog
                .records
                .contains_key("only-co")
        );
    }

    #[test]
    fn startup_degraded_read_keeps_healthy_rows_and_blocks_edits_until_recovered() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("healthy-org", |o| o.name = "Healthy Org".into())
            .unwrap();
        Companies::save_company(
            root.path(),
            Company {
                id: "healthy-co".into(),
                name: "Healthy Local".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let (_peer, journal, backup) =
            write_peer_company_journal(root.path(), "damaged-co", "Damaged Peer");
        fs::write(&journal, b"{damaged").unwrap();

        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.companies = CompanyUi::load(root.path());
            s.companies.open = true;
            s.reload_orgs();
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.companies.read_error);
        assert!(!rt.state.companies.loaded_complete);
        assert!(rt.state.companies.needs_migration);
        assert!(rt.state.company_edit_blocked());
        assert!(shows(&rt, "Could not read companies"));
        assert!(rt.find("company-read-retry").is_some());
        assert!(!shows(&rt, "No companies yet"));
        assert!(shows(&rt, "Healthy Org"));
        assert!(
            rt.state
                .companies
                .data
                .catalog
                .records
                .contains_key("healthy-co")
        );
        assert!(
            !rt.state
                .companies
                .data
                .catalog
                .records
                .contains_key("damaged-co")
        );

        fs::copy(&backup, &journal).unwrap();
        press_retry_key(&mut rt);
        assert!(shows(&rt, "Reading companies..."));
        let recovered = Companies::migrate(root.path()).unwrap();
        refresh_catalog(&mut rt, Some(recovered));
        drain(&mut rt);
        assert!(!rt.state.companies.read_error);
        assert!(rt.state.companies.loaded_complete);
        assert!(!rt.state.companies.needs_migration);
        assert!(!rt.state.company_edit_blocked());
        assert!(rt.find("company-read-retry").is_none());
        assert!(
            rt.state
                .companies
                .data
                .catalog
                .records
                .contains_key("healthy-co")
        );
        assert!(
            rt.state
                .companies
                .data
                .catalog
                .records
                .contains_key("damaged-co")
        );
    }

    #[test]
    fn alias_lines_round_trip_and_append_without_reinterpreting_saved_names() {
        for (name, first, second, extra) in [
            ("Cloud Vision", "CloudVision", "CV", "CloudVis"),
            ("Pacific Trading", "PacTrade", "PT", "Pacific T"),
            ("Pacific Trading", "Pacific", "P.T.", "Pacific T"),
            ("IBM", "Big Blue", "I.B.M.", "IBM Labs"),
            (
                "PT Contoso",
                "Contoso Jakarta, P.T.",
                "Contoso",
                "Contoso Bali",
            ),
            (
                "Fabrikam Global",
                "Fabrikam Spain",
                "F.I.T.",
                "Fabrikam UK, S.L.",
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut rt = directory(root.path());
            let text = format!("{first}\n{second}");
            tap(&mut rt, "company-add");
            rt.update(|s, _| {
                s.companies.name = TextEdit::new(name);
                s.companies.aliases = TextEdit::new(&text);
                s.save_org();
            });
            drain(&mut rt);
            let id = rt.state.companies.new_company_id.clone().unwrap();
            for append in [false, true] {
                rt.update(|s, _| {
                    s.companies.selected = Some(id.clone());
                    s.edit_company();
                    assert_eq!(s.companies.aliases.text, text);
                    if append {
                        s.companies.aliases = TextEdit::new(format!("{text}\n{extra}"));
                    }
                    s.save_org();
                });
                drain(&mut rt);
                assert_eq!(rt.state.companies.notice, None);
                let mut expected = vec![first, second];
                if append {
                    expected.push(extra);
                }
                let disk = core::TaskStore::new(root.path().to_path_buf())
                    .orgs_snapshot()
                    .unwrap();
                assert_eq!(disk.orgs[&id].data.aliases, expected);
            }
        }
        assert_eq!(
            parse_aliases("  CloudVision, CV \r\n\n CV\nCV \ncv"),
            ["CloudVision, CV", "CV", "cv"]
        );
    }

    #[test]
    fn split_only_the_new_alias_line_at_the_caret_and_undo_in_one_step() {
        for width in [360.0, 1320.0] {
            let root = tempfile::tempdir().unwrap();
            let store = core::TaskStore::new(root.path().to_path_buf());
            store
                .update_org("pt", |o| {
                    o.name = "PT Contoso".into();
                    o.aliases = vec!["Contoso Jakarta, P.T.".into()];
                })
                .unwrap();
            let mut rt = directory_at(root.path(), width);
            rt.update(|s, _| {
                s.companies.selected = Some("pt".into());
                s.edit_company();
            });
            rt.settle_all();
            rt.frame(0.0);
            assert!(shows(&rt, "One alias per line."));
            assert!(rt.find("company-split-aliases").is_none());
            let [x, _, w, h] = rt
                .elements()
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("company-aliases"))
                .unwrap()
                .rect;
            assert!(x >= 0.0 && w > 0.0 && x + w <= width + 0.5 && h > Size::ROW);
            rt.update(|s, tx| {
                let edit = &mut s.companies.aliases;
                edit.set_caret(edit.text.len());
                tx.focus("company-aliases", true);
            });
            rt.frame(0.0);
            rt.key(rune::KeyEvent {
                key: rune::Key::Enter,
                mods: Default::default(),
            });
            rt.paste("Bali, West\nEast, South");
            rt.settle_all();
            rt.frame(0.0);
            let original = "Contoso Jakarta, P.T.\nBali, West\nEast, South";
            assert_eq!(rt.state.companies.aliases.text, original);
            for (at, offered) in [(3, false), ("Contoso Jakarta, P.T.\nBali".len(), true)] {
                rt.update(|s, _| s.companies.aliases.set_caret(at));
                rt.settle_all();
                rt.frame(0.0);
                assert_eq!(rt.find("company-split-aliases").is_some(), offered, "{at}");
            }
            rt.update(|s, _| s.companies.aliases.set_caret(original.len()));
            rt.settle_all();
            rt.frame(0.0);
            tap(&mut rt, "company-split-aliases");
            assert_eq!(
                rt.state.companies.aliases.text,
                "Contoso Jakarta, P.T.\nBali, West\nEast\nSouth"
            );
            assert!(rt.find("company-split-aliases").is_none());
            let mods = rune::Mods {
                cmd: true,
                ctrl: !cfg!(target_os = "macos"),
                logo: cfg!(target_os = "macos"),
                ..Default::default()
            };
            rt.key(rune::KeyEvent {
                key: rune::Key::Text("z".into()),
                mods,
            });
            rt.frame(0.0);
            assert_eq!(rt.state.companies.aliases.text, original);
            rt.key(rune::KeyEvent {
                key: rune::Key::Enter,
                mods,
            });
            rt.frame(0.0);
            drain(&mut rt);
            assert_eq!(
                store.orgs_snapshot().unwrap().orgs["pt"].data.aliases,
                ["Contoso Jakarta, P.T.", "Bali, West", "East, South"]
            );
        }
    }

    #[test]
    fn short_aliases_collide_unless_the_owner_uses_the_legal_form_as_a_word() {
        for (owner, name, alias, clash) in [
            ("Cloud Vision", "Curie Ventures", "CV", true),
            ("Pacific Trading", "Pine Trading", "P.T.", true),
            ("PTX Contoso", "PT Fabrikam", "P.T.", true),
            ("PT Contoso", "PT Fabrikam", "P.T.", false),
            ("Contoso PT", "PT Fabrikam", "P.T.", false),
            ("CV Contoso", "CV Fabrikam", "CV", false),
        ] {
            let root = tempfile::tempdir().unwrap();
            let store = core::TaskStore::new(root.path().to_path_buf());
            store
                .update_org("owner", |o| {
                    o.name = owner.into();
                    o.aliases = vec![alias.into()];
                })
                .unwrap();
            let mut rt = directory(root.path());
            tap(&mut rt, "company-add");
            rt.update(|s, _| {
                s.companies.name = TextEdit::new(name);
                s.companies.aliases = TextEdit::new(alias);
                s.save_org();
            });
            drain(&mut rt);
            assert_eq!(
                rt.state.companies.notice,
                clash.then(|| format!("\"{alias}\" belongs to {owner}. Merge them instead."))
            );
            assert_eq!(
                store.orgs_snapshot().unwrap().orgs.len(),
                if clash { 1 } else { 2 }
            );
        }
    }

    #[test]
    fn pasted_company_domains_and_aliases_save_as_separate_entries() {
        for newline in ["\n", "\r\n"] {
            let root = tempfile::tempdir().unwrap();
            let mut rt = directory(root.path());
            tap(&mut rt, "company-add");
            rt.update(|s, _| s.companies.name = TextEdit::new("Northwind Labs"));
            rt.frame(0.0);

            tap(&mut rt, "company-domain");
            assert!(rt.state.companies.domains.focused);
            rt.paste(["northwind.example", "contoso.example"].join(newline));
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                rt.state.companies.domains.text,
                "northwind.example, contoso.example"
            );

            tap(&mut rt, "company-aliases");
            assert!(rt.state.companies.aliases.focused);
            rt.paste(["Northwind", "NW Trading", "NWT"].join(newline));
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                rt.state.companies.aliases.text,
                "Northwind\nNW Trading\nNWT"
            );

            tap(&mut rt, "company-save");
            drain(&mut rt);

            let id = rt.state.companies.new_company_id.clone().unwrap();
            let org = &rt.state.orgs.orgs[&id].data;
            assert_eq!(org.domains, vec!["northwind.example", "contoso.example"]);
            assert_eq!(org.aliases, vec!["Northwind", "NW Trading", "NWT"]);
            assert!(rt.state.companies.domain_error.is_none());

            let on_disk = core::TaskStore::new(root.path().to_path_buf())
                .orgs_snapshot()
                .unwrap();
            assert_eq!(
                on_disk.orgs[&id].data.domains,
                vec!["northwind.example", "contoso.example"]
            );
            assert_eq!(
                on_disk.orgs[&id].data.aliases,
                vec!["Northwind", "NW Trading", "NWT"]
            );
        }
    }

    #[test]
    fn single_pasted_company_domain_and_alias_save_as_before() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        tap(&mut rt, "company-add");
        rt.update(|s, _| s.companies.name = TextEdit::new("Fabrikam Labs"));
        rt.frame(0.0);

        tap(&mut rt, "company-domain");
        rt.paste("fabrikam.example");
        rt.settle_all();
        rt.frame(0.0);

        tap(&mut rt, "company-aliases");
        rt.paste("Fabrikam Trading");
        rt.settle_all();
        rt.frame(0.0);

        tap(&mut rt, "company-save");
        drain(&mut rt);

        let id = rt.state.companies.new_company_id.clone().unwrap();
        let org = &rt.state.orgs.orgs[&id].data;
        assert_eq!(org.domains, vec!["fabrikam.example"]);
        assert_eq!(org.aliases, vec!["Fabrikam Trading"]);
    }

    #[test]
    fn company_aliases_keep_legal_suffixes_and_round_trip() {
        for (input, expected) in [
            ("Northwind Traders, Inc.", vec!["Northwind Traders, Inc."]),
            (
                "Northwind Traders, Inc.\nNorthwind Holdings, LLC",
                vec!["Northwind Traders, Inc.", "Northwind Holdings, LLC"],
            ),
            (
                "Northwind\nNW Trading\nNWT",
                vec!["Northwind", "NW Trading", "NWT"],
            ),
            ("Inc.\nNorthwind", vec!["Inc.", "Northwind"]),
            ("Inc.\nLtd.", vec!["Inc.", "Ltd."]),
            (
                "Alpine Systems, pvt. ltd.\nBeacon Works, GMBH\nCedar Group, L.L.C.\nHarbor, Corp\nSummit, Co.",
                vec![
                    "Alpine Systems, pvt. ltd.",
                    "Beacon Works, GMBH",
                    "Cedar Group, L.L.C.",
                    "Harbor, Corp",
                    "Summit, Co.",
                ],
            ),
        ] {
            let parsed = parse_aliases(input);
            assert_eq!(parsed, expected, "{input}");
            assert_eq!(parse_aliases(&parsed.join("\n")), parsed, "{input}");
        }
    }

    #[test]
    fn company_aliases_cover_international_dotted_and_initials_rules() {
        for (company_name, input, expected) in [
            (
                "Contoso",
                "Contoso Iberia, S.L.",
                vec!["Contoso Iberia, S.L."],
            ),
            (
                "Contoso",
                "Contoso Iberia, S.L.U.\nContoso Sur, S.A.U.",
                vec!["Contoso Iberia, S.L.U.", "Contoso Sur, S.A.U."],
            ),
            (
                "Contoso",
                "Contoso Mexico, S.A.  de  C.V.\nContoso Norte, S. de R.L. de C.V.",
                vec![
                    "Contoso Mexico, S.A.  de  C.V.",
                    "Contoso Norte, S. de R.L. de C.V.",
                ],
            ),
            (
                "Contoso",
                "Contoso Poland, Sp. z o.o.\nContoso Czech, s.r.o.\nContoso Nord, a.s.",
                vec![
                    "Contoso Poland, Sp. z o.o.",
                    "Contoso Czech, s.r.o.",
                    "Contoso Nord, a.s.",
                ],
            ),
            (
                "Nordic",
                "Nordic Freight, A/S\nNordic Rail, ApS\nNordic Tech, K.K.\nNordic South, Ltda.",
                vec![
                    "Nordic Freight, A/S",
                    "Nordic Rail, ApS",
                    "Nordic Tech, K.K.",
                    "Nordic South, Ltda.",
                ],
            ),
            (
                "Contoso",
                "Contoso Andes, E.I.R.L.\nContoso Labs, Xy. Z.\nContoso Trade, X.Y. de Z.",
                vec![
                    "Contoso Andes, E.I.R.L.",
                    "Contoso Labs, Xy. Z.",
                    "Contoso Trade, X.Y. de Z.",
                ],
            ),
            (
                "Fabrikam",
                "Fabrikam Iberia Trading\nF.I.T.",
                vec!["Fabrikam Iberia Trading", "F.I.T."],
            ),
            (
                "Fabrikam Iberia Trading",
                "Fabrikam Spain\nF.I.T.",
                vec!["Fabrikam Spain", "F.I.T."],
            ),
            (
                "Fabrikam",
                "Fabrikam Iberia\nFIT\nNorthwind\nWest",
                vec!["Fabrikam Iberia", "FIT", "Northwind", "West"],
            ),
        ] {
            let parsed = parse_aliases(input);
            assert_eq!(parsed, expected, "{company_name} / {input}");
            assert_eq!(
                parse_aliases(&parsed.join("\n")),
                parsed,
                "{company_name} / {input}"
            );
        }
    }

    const OWN_ABBREVIATIONS: [(&str, &str, [&str; 2]); 9] = [
        ("IBM", "Big Blue\nI.B.M.", ["Big Blue", "I.B.M."]),
        (
            "International Business Machines Corporation",
            "Big Blue\nI.B.M.",
            ["Big Blue", "I.B.M."],
        ),
        (
            "IBM",
            "International Business Machines Corp\nI.B.M.",
            ["International Business Machines Corp", "I.B.M."],
        ),
        (
            "KPMG",
            "Klynveld Peat\nK.P.M.G.",
            ["Klynveld Peat", "K.P.M.G."],
        ),
        (
            "International Business Machines",
            "Big Blue\nI.B.M.",
            ["Big Blue", "I.B.M."],
        ),
        ("Big Blue", "IBM\nI.B.M.", ["IBM", "I.B.M."]),
        ("IBM India", "Big Blue\nI.B.M.", ["Big Blue", "I.B.M."]),
        ("Hewlett-Packard", "Big HP\nH.P.", ["Big HP", "H.P."]),
        (
            "The Northwind Trading Company",
            "Northwind\nN.T.C.",
            ["Northwind", "N.T.C."],
        ),
    ];

    #[test]
    fn a_companys_own_dotted_initials_are_a_separate_alias() {
        for (name, input, expected) in OWN_ABBREVIATIONS.into_iter().chain([
            ("NWT Ltd", "Northwind\nN.W.T.", ["Northwind", "N.W.T."]),
            ("NWT, Inc.", "Northwind\nN.W.T.", ["Northwind", "N.W.T."]),
            ("N.W.T.", "Northwind\nN.W.T.", ["Northwind", "N.W.T."]),
            (
                "Fabrikam",
                "Northwind Wide Trading Pvt. Ltd.\nN.W.T.",
                ["Northwind Wide Trading Pvt. Ltd.", "N.W.T."],
            ),
            (
                "Northwind Trading Company",
                "Northwind\nN.T.C.",
                ["Northwind", "N.T.C."],
            ),
            (
                "The Northwind Trading Company",
                "Northwind\nN.T.",
                ["Northwind", "N.T."],
            ),
            (
                "North-West Trading",
                "Northwind\nN.T.",
                ["Northwind", "N.T."],
            ),
            ("Fabrikam", "NWT India\nN.W.T.", ["NWT India", "N.W.T."]),
        ]) {
            let parsed = parse_aliases(input);
            assert_eq!(parsed, expected, "{name} / {input}");
            assert_eq!(
                parse_aliases(&parsed.join("\n")),
                parsed,
                "{name} / {input}"
            );
        }
        for (name, input) in [
            ("Contoso", "Contoso Iberia, S.L."),
            ("Fabrikam", "Contoso Iberia, S.L."),
            ("SL", "Contoso Iberia, S.L."),
            ("Contoso SL", "Contoso Iberia, S.L."),
            ("Contoso", "Contoso Andes, E.I.R.L."),
            ("Contoso, EIRL", "Contoso Andes, E.I.R.L."),
            ("Contoso, SL", "Contoso Iberia, S.L."),
            ("Contoso EIRL", "Contoso Andes, E.I.R.L."),
            ("The Contoso-Andes EIRL", "Contoso Andes, E.I.R.L."),
            ("Contoso", "Sol Levante, S.L."),
            ("Fit Foods", "Contoso Andes, F.I.T."),
        ] {
            assert_eq!(parse_aliases(input), [input], "{name}");
        }
    }

    #[test]
    fn own_dotted_initials_save_reopen_and_clash_with_a_second_company() {
        for (name, input, expected) in OWN_ABBREVIATIONS {
            let root = tempfile::tempdir().unwrap();
            let mut rt = directory(root.path());
            tap(&mut rt, "company-add");
            rt.update(|s, _| {
                s.companies.name = TextEdit::new(name);
                s.companies.aliases = TextEdit::new(input);
            });
            rt.frame(0.0);
            tap(&mut rt, "company-save");
            drain(&mut rt);
            assert_eq!(rt.state.companies.notice, None, "{name} / {input}");
            let id = rt.state.companies.new_company_id.clone().unwrap();
            assert_eq!(rt.state.orgs.orgs[&id].data.aliases, expected);

            tap(&mut rt, "company-add");
            rt.update(|s, _| {
                s.companies.name = TextEdit::new("Fabrikam");
                s.companies.aliases = TextEdit::new(expected[1]);
            });
            rt.frame(0.0);
            tap(&mut rt, "company-save");
            assert!(!rt.state.edit_busy);
            assert_eq!(
                rt.state.companies.notice,
                Some(format!(
                    "\"{}\" belongs to {name}. Merge them instead.",
                    expected[1]
                ))
            );

            rt.update(|s, _| {
                s.companies.notice = None;
                s.orgs = core::TaskStore::new(s.store.root.clone())
                    .orgs_snapshot()
                    .unwrap();
                s.companies.selected = Some(id.clone());
                s.edit_company();
                let (text, aliases) = s.companies.saved_aliases.as_ref().unwrap();
                assert_eq!(text, input);
                assert_eq!(*aliases, expected);
                s.companies.aliases = TextEdit::new(format!("{input} "));
                s.save_org();
            });
            drain(&mut rt);
            assert_eq!(rt.state.companies.notice, None, "{name} / {input}");
            assert_eq!(rt.state.orgs.orgs[&id].data.aliases, expected);
        }
    }

    #[test]
    fn a_legal_form_in_front_of_the_name_stays_with_its_alias() {
        for (name, input, expected) in [
            (
                "AB Contoso",
                "Contoso Sweden, A.B.",
                &["Contoso Sweden, A.B."][..],
            ),
            (
                "PT Contoso",
                "Contoso Jakarta, P.T.",
                &["Contoso Jakarta, P.T."][..],
            ),
            (
                "CV Fabrikam",
                "Fabrikam Bandung, C.V.",
                &["Fabrikam Bandung, C.V."][..],
            ),
            (
                "OOO Contoso",
                "Contoso Moscow, O.O.O.",
                &["Contoso Moscow, O.O.O."][..],
            ),
            (
                "Contoso",
                "PT Contoso Indonesia\nContoso Jakarta, P.T.",
                &["PT Contoso Indonesia", "Contoso Jakarta, P.T."][..],
            ),
        ] {
            assert_eq!(parse_aliases(input), expected, "{name}");
        }

        assert_eq!(
            parse_aliases("Contoso Jakarta, P.T.\nContoso Bali"),
            ["Contoso Jakarta, P.T.", "Contoso Bali"]
        );
    }

    #[test]
    fn stored_dotted_alias_stays_separate_when_other_aliases_change() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("fit", |o| {
                o.name = "Fabrikam Global".into();
                o.aliases = ["Fabrikam Spain", "F.I.T.", "S.L."]
                    .map(String::from)
                    .to_vec();
            })
            .unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.companies.selected = Some("fit".into());
            s.edit_company();
            assert_eq!(s.companies.aliases.text, "Fabrikam Spain\nF.I.T.\nS.L.");
            s.companies.aliases = TextEdit::new("Fabrikam Spain\nF.I.T.\nFabrikam UK, S.L.");
            s.save_org();
        });
        drain(&mut rt);
        assert_eq!(
            store.orgs_snapshot().unwrap().orgs["fit"].data.aliases,
            ["Fabrikam Spain", "F.I.T.", "Fabrikam UK, S.L."]
        );
    }

    #[test]
    fn international_and_unlisted_suffix_pairs_save_and_clash_checks_hold() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());

        let save_new = |rt: &mut Runtime<State>, name: &str, aliases: &str| {
            tap(rt, "company-add");
            rt.update(|s, _| {
                s.companies.name = TextEdit::new(name);
                s.companies.aliases = TextEdit::new(aliases);
            });
            rt.frame(0.0);
            tap_save(rt);
            drain(rt);
            assert!(
                rt.state.companies.notice.is_none(),
                "{name} / {aliases}: {:?}",
                rt.state.companies.notice
            );
            rt.state.companies.new_company_id.clone().unwrap()
        };

        let mut saved = Vec::new();
        for (name, alias) in [
            ("PT Contoso", "Contoso Jakarta, P.T."),
            ("PT Fabrikam", "Fabrikam Jakarta, P.T."),
            ("Contoso Iberia", "Contoso Iberia, S.L."),
            ("Fabrikam Iberia", "Fabrikam Iberia, S.L."),
            ("Contoso Mexico", "Contoso Mexico, S.A. de C.V."),
            ("Fabrikam Mexico", "Fabrikam Mexico, S.A. de C.V."),
            ("Nordic Freight", "Nordic Freight, A/S"),
            ("Baltic Freight", "Baltic Freight, A/S"),
            ("Contoso Andes", "Contoso Andes, E.I.R.L."),
            ("Fabrikam Andes", "Fabrikam Andes, E.I.R.L."),
        ] {
            let id = save_new(&mut rt, name, alias);
            assert_eq!(rt.state.orgs.orgs[&id].data.aliases, vec![alias]);
            saved.push((id, vec![alias.to_string()], alias.to_string()));
        }

        let fit_id = save_new(
            &mut rt,
            "Fabrikam Trading",
            "Fabrikam Iberia Trading\nF.I.T.",
        );
        let fit_aliases = vec!["Fabrikam Iberia Trading".to_string(), "F.I.T.".to_string()];
        assert_eq!(rt.state.orgs.orgs[&fit_id].data.aliases, fit_aliases);
        saved.push((
            fit_id,
            fit_aliases,
            "Fabrikam Iberia Trading\nF.I.T.".to_string(),
        ));

        tap(&mut rt, "company-add");
        rt.update(|s, _| {
            s.companies.name = TextEdit::new("Alpine");
            s.companies.aliases = TextEdit::new("F.I.T.");
        });
        rt.frame(0.0);
        tap_save(&mut rt);
        assert!(!rt.state.edit_busy);
        assert!(rt.state.companies.editing);
        assert_eq!(
            rt.state.companies.notice.as_deref(),
            Some("\"F.I.T.\" belongs to Fabrikam Trading. Merge them instead.")
        );

        rt.update(|s, _| {
            s.companies.notice = None;
            s.companies.aliases = TextEdit::new("Contoso Iberia, S.L.");
            s.save_org();
        });
        assert!(!rt.state.edit_busy);
        assert!(rt.state.companies.editing);
        assert_eq!(
            rt.state.companies.notice.as_deref(),
            Some("\"Contoso Iberia, S.L.\" belongs to Contoso Iberia. Merge them instead.")
        );

        rt.update(|s, _| s.companies.notice = None);
        for (id, expected, expected_text) in &saved {
            rt.update(|s, _| {
                s.companies.selected = Some(id.clone());
                s.edit_company();
                assert_eq!(s.companies.aliases.text, *expected_text);
                s.companies.aliases = TextEdit::new(format!("{expected_text} "));
                s.save_org();
            });
            drain(&mut rt);
            assert!(rt.state.companies.notice.is_none());
            assert_eq!(rt.state.orgs.orgs[id].data.aliases, *expected);
        }

        let on_disk = core::TaskStore::new(root.path().to_path_buf())
            .orgs_snapshot()
            .unwrap();
        for (id, expected, _) in &saved {
            assert_eq!(on_disk.orgs[id].data.aliases, *expected);
        }

        let fit_id = &saved.last().unwrap().0;
        rt.update(|s, _| {
            s.companies.selected = Some(fit_id.clone());
            s.edit_company();
            s.companies.aliases = TextEdit::new("Fabrikam Spain\nF.I.T.");
            s.save_org();
        });
        drain(&mut rt);
        assert!(rt.state.companies.notice.is_none());
        assert_eq!(
            rt.state.orgs.orgs[fit_id].data.aliases,
            ["Fabrikam Spain", "F.I.T."]
        );
    }

    #[test]
    fn company_tasks_flatten_line_breaks_to_one_line_height() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("meetings").join("org-lines-1");
        fs::create_dir_all(&dir).unwrap();
        let cases = [
            ("plain", "Pack the blue box today"),
            ("lf", "Pack\nthe\nblue\nbox\ntoday"),
            ("crlf", "Pack\r\nthe\r\nblue\r\nbox\r\ntoday"),
        ];
        let todos: Vec<_> = cases
            .iter()
            .map(|&(id, task)| serde_json::json!({"id": id, "task": task, "owner": "Alex Guest"}))
            .collect();
        fs::write(
            dir.join("english-summary.json"),
            serde_json::json!({"title": "Client sync", "people": ["Alex Guest"], "todo": todos})
                .to_string(),
        )
        .unwrap();
        fs::write(dir.join("manifest.json"), r#"{"created_at_ms":1000}"#).unwrap();
        let (meetings, errors) = core::scan_in(&root.path().join("meetings"));
        assert!(errors.is_empty());
        let tasks = core::build_tasks(
            &meetings,
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
        );
        let mut state = State::new();
        (state.config.features.people, state.companies) = (true, CompanyUi::default());
        state.sidebar_open.set(false);
        state.app_w.set(1320.0);
        state.store.root = root.path().into();
        let mut orgs = OrgsSnapshot::default();
        orgs.orgs
            .insert("acme".into(), reg(org("Acme", &["acme.example"])));
        set_orgs(&mut state, orgs);
        state.tasks.teams = core::Teams::default();
        state.people.prefs.people_existing_meetings = Some(Default::default());
        state.people.prefs.people_since_ms = Some(0);
        state.companies.data.catalog.people.insert(
            core::people::key("Alex Guest"),
            core::companies::PersonLink {
                company_id: Some("acme".into()),
                ..Default::default()
            },
        );
        (state.meetings, state.tasks.all) = (meetings, tasks);
        (state.companies.open, state.companies.selected) = (true, Some("acme".into()));
        let mut rt = Runtime::with_text(
            state,
            crate::ui::view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let by_key = |key: &str| {
            elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        let plain_h = by_key("company-task-org-lines-1-0").rect[3];
        for (i, (id, raw)) in cases.iter().enumerate() {
            let row = by_key(&format!("company-task-org-lines-1-{i}"));
            assert!((row.rect[3] - plain_h).abs() <= 0.5, "{id}: {:?}", row.rect);
            let shown = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.path.starts_with(&row.path)
                        && e.text.as_deref() == Some("Pack the blue box today")
                })
                .unwrap_or_else(|| panic!("missing flattened text for {id}"));
            assert!(
                !shown.text_cut && shown.rect[3] <= roles::NAME.lh + 1.0,
                "{id}: {:?}",
                shown.rect
            );
            assert!(
                !elements.iter().any(|e| {
                    !e.exiting
                        && e.path.starts_with(&row.path)
                        && e.text.as_deref().is_some_and(|t| t.contains(['\n', '\r']))
                }),
                "{id}: raw line break remained"
            );
            assert_eq!(rt.state.tasks.all[i].task, *raw);
            assert_eq!(rt.state.tasks.all[i].title, *raw);
        }
    }

    #[test]
    fn two_companies_with_legal_suffix_aliases_save_and_survive_reopen() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());

        tap(&mut rt, "company-add");
        rt.update(|s, _| {
            s.companies.name = TextEdit::new("Northwind");
            s.companies.aliases = TextEdit::new("Northwind Traders, Inc.");
        });
        rt.frame(0.0);
        tap_save(&mut rt);
        drain(&mut rt);
        let northwind_id = rt.state.companies.new_company_id.clone().unwrap();
        assert!(rt.state.companies.notice.is_none());
        assert_eq!(
            rt.state.orgs.orgs[&northwind_id].data.aliases,
            vec!["Northwind Traders, Inc."]
        );

        tap(&mut rt, "company-add");
        rt.update(|s, _| {
            s.companies.name = TextEdit::new("Contoso");
            s.companies.aliases = TextEdit::new("Contoso Pharma, Inc.");
        });
        rt.frame(0.0);
        tap_save(&mut rt);
        drain(&mut rt);
        let contoso_id = rt.state.companies.new_company_id.clone().unwrap();
        assert_ne!(contoso_id, northwind_id);
        assert!(rt.state.companies.notice.is_none());
        assert_eq!(
            rt.state.orgs.orgs[&contoso_id].data.aliases,
            vec!["Contoso Pharma, Inc."]
        );

        tap(&mut rt, "company-add");
        rt.update(|s, _| s.companies.name = TextEdit::new("Fabrikam"));
        rt.frame(0.0);
        tap(&mut rt, "company-aliases");
        rt.paste("Fabrikam Retail, Inc.\nFabrikam Logistics, LLC");
        rt.settle_all();
        rt.frame(0.0);
        tap_save(&mut rt);
        drain(&mut rt);
        let fabrikam_id = rt.state.companies.new_company_id.clone().unwrap();
        assert_eq!(
            rt.state.orgs.orgs[&fabrikam_id].data.aliases,
            vec!["Fabrikam Retail, Inc.", "Fabrikam Logistics, LLC"]
        );

        tap(&mut rt, "company-add");
        rt.update(|s, _| {
            s.companies.name = TextEdit::new("Alpine");
            s.companies.aliases = TextEdit::new("Northwind Traders, Inc.");
        });
        rt.frame(0.0);
        tap_save(&mut rt);
        assert!(!rt.state.edit_busy);
        assert!(rt.state.companies.editing);
        assert_eq!(
            rt.state.companies.notice.as_deref(),
            Some("\"Northwind Traders, Inc.\" belongs to Northwind. Merge them instead.")
        );

        rt.update(|s, _| {
            s.companies.notice = None;
            s.companies.selected = Some(northwind_id.clone());
            s.edit_company();
            assert_eq!(s.companies.aliases.text, "Northwind Traders, Inc.");
            s.save_org();
        });
        drain(&mut rt);
        assert_eq!(
            rt.state.orgs.orgs[&northwind_id].data.aliases,
            vec!["Northwind Traders, Inc."]
        );

        rt.update(|s, _| {
            s.companies.selected = Some(fabrikam_id.clone());
            s.edit_company();
            assert_eq!(
                s.companies.aliases.text,
                "Fabrikam Retail, Inc.\nFabrikam Logistics, LLC"
            );
            s.save_org();
        });
        drain(&mut rt);
        let on_disk = core::TaskStore::new(root.path().to_path_buf())
            .orgs_snapshot()
            .unwrap();
        assert_eq!(
            on_disk.orgs[&northwind_id].data.aliases,
            vec!["Northwind Traders, Inc."]
        );
        assert_eq!(
            on_disk.orgs[&contoso_id].data.aliases,
            vec!["Contoso Pharma, Inc."]
        );
        assert_eq!(
            on_disk.orgs[&fabrikam_id].data.aliases,
            vec!["Fabrikam Retail, Inc.", "Fabrikam Logistics, LLC"]
        );
    }

    #[test]
    fn existing_comma_alias_survives_unchanged_and_stray_suffix_does_not_block() {
        let root = tempfile::tempdir().unwrap();
        let store = core::TaskStore::new(root.path().to_path_buf());
        store
            .update_org("northwind", |o| {
                o.name = "Northwind".into();
                o.aliases = vec!["Northwind Traders".into(), "Inc.".into()];
            })
            .unwrap();
        store
            .update_org("beacon", |o| {
                o.name = "Beacon".into();
                o.aliases = vec!["Beacon, West".into()];
            })
            .unwrap();

        let mut rt = directory(root.path());
        assert_eq!(
            rt.state.orgs.orgs["northwind"].data.aliases,
            vec!["Northwind Traders", "Inc."]
        );

        tap(&mut rt, "company-add");
        rt.update(|s, _| {
            s.companies.name = TextEdit::new("Contoso");
            s.companies.aliases = TextEdit::new("Contoso Pharma, Inc.");
        });
        rt.frame(0.0);
        tap(&mut rt, "company-save");
        drain(&mut rt);
        assert!(rt.state.companies.notice.is_none());

        tap(&mut rt, "company-add");
        rt.update(|s, _| {
            s.companies.name = TextEdit::new("Fabrikam");
            s.companies.aliases = TextEdit::new("Inc.\nFabrikam Labs");
        });
        rt.frame(0.0);
        tap(&mut rt, "company-save");
        drain(&mut rt);
        let fabrikam_id = rt.state.companies.new_company_id.clone().unwrap();
        assert!(rt.state.companies.notice.is_none());
        assert_eq!(
            rt.state.orgs.orgs[&fabrikam_id].data.aliases,
            vec!["Inc.", "Fabrikam Labs"]
        );

        rt.update(|s, _| {
            s.companies.selected = Some("beacon".into());
            s.edit_company();
            assert_eq!(s.companies.aliases.text, "Beacon, West");
            s.companies.notes = TextEdit::new("Updated notes");
            s.save_org();
        });
        drain(&mut rt);
        rt.update(|s, _| {
            s.companies.selected = Some("northwind".into());
            s.edit_company();
            assert_eq!(s.companies.aliases.text, "Northwind Traders\nInc.");
            s.companies.notes = TextEdit::new("Called today");
            s.save_org();
        });
        drain(&mut rt);
        let on_disk = store.orgs_snapshot().unwrap();
        assert_eq!(on_disk.orgs["northwind"].data.notes, "Called today");
        assert_eq!(
            on_disk.orgs["northwind"].data.aliases,
            vec!["Northwind Traders", "Inc."]
        );
        assert_eq!(on_disk.orgs["beacon"].data.aliases, vec!["Beacon, West"]);
        assert_eq!(on_disk.orgs["beacon"].data.notes, "Updated notes");

        store
            .update_org("inc-mag", |o| o.name = "Inc.".into())
            .unwrap();
        rt.update(|s, _| {
            s.orgs = store.orgs_snapshot().unwrap();
            s.companies.selected = None;
            s.companies.new_company_id = None;
            s.edit_company();
            s.companies.name = TextEdit::new("Harbor");
            s.companies.aliases = TextEdit::new("Inc.\nHarbor Labs");
            s.save_org();
            assert!(!s.edit_busy);
            assert_eq!(
                s.companies.notice.as_deref(),
                Some("\"Inc.\" belongs to Inc. Merge them instead.")
            );
        });
    }

    #[test]
    fn pasting_a_second_company_domain_keeps_both_separate_on_disk() {
        for newline in ["\n", "\r\n"] {
            let root = tempfile::tempdir().unwrap();
            core::TaskStore::new(root.path().to_path_buf())
                .update_org("northwind", |o| {
                    o.name = "Northwind Labs".into();
                    o.domains = vec!["northwind.example".into()];
                })
                .unwrap();

            let mut rt = directory(root.path());
            tap(&mut rt, "company-northwind");
            assert_eq!(rt.state.companies.selected.as_deref(), Some("northwind"));

            tap(&mut rt, "company-more");
            assert!(rt.state.companies.editing);
            assert_eq!(rt.state.companies.domains.text, "northwind.example");

            let rect = rt
                .elements()
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("company-domain"))
                .expect("missing company-domain")
                .rect;
            let (x, y) = (rect[0] + rect[2] - 8.0, rect[1] + rect[3] / 2.0);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.settle_all();
            rt.frame(0.0);
            rt.frame(0.25);
            rt.settle_all();
            rt.frame(0.0);

            assert!(rt.state.companies.domains.focused);
            let end = "northwind.example".len();
            assert_eq!(rt.state.companies.domains.range(), (end, end));

            rt.paste(format!("contoso.example{newline}"));
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                rt.state.companies.domains.text,
                "northwind.example, contoso.example"
            );

            tap(&mut rt, "company-save");
            drain(&mut rt);

            let want = vec!["northwind.example", "contoso.example"];
            assert_eq!(rt.state.orgs.orgs["northwind"].data.domains, want);
            assert!(rt.state.companies.domain_error.is_none());

            let on_disk = core::TaskStore::new(root.path().to_path_buf())
                .orgs_snapshot()
                .unwrap();
            assert_eq!(on_disk.orgs["northwind"].data.domains, want);
        }
    }

    #[test]
    fn company_page_puts_meeting_titles_on_one_line() {
        crate::ui::list::assert_titles_on_one_line(
            &[
                "Supplier catch up",
                "Supplier catch up: Supplier catch up",
                "Supplier catch up · 12 Nov 2026",
                "Supplier catch up · 12 Nov",
                "Open Supplier catch up",
                "Avery · Supplier catch up",
            ],
            |_| {},
            |s, _| {
                let p = theme::palette(true);
                let meeting = &s.meetings[0];
                let decisions: Vec<_> = meeting.points().map(|point| (meeting, point)).collect();
                let groups = core::companies::group_decisions(&decisions);
                col()
                    .child(meeting_row(
                        meeting,
                        &meeting.title,
                        &icons::MEETINGS,
                        "meeting".into(),
                        p,
                    ))
                    .child(decision_row(s, &groups[0], 0, p))
                    .child(task_group(
                        "tasks",
                        "Tasks".into(),
                        String::new(),
                        &[&s.tasks.all[0]],
                        &icons::CIRCLE,
                        p,
                    ))
            },
        );
    }
}
