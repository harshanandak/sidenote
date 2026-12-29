//! The Memory page: what the company memory holds, one claim per row, with the proposals the
//! daily check wants approved and, until the owner accepts it, the migration of the old text.
//! Every change here is the owner's own action; the daily check only proposes.
use super::{
    State, cards,
    check::{copy_row, prose, source_rows},
    icons,
    kit::{
        button::{ButtonVariant, button as kit_button},
        notice::{NoticeVariant, notice_surface},
        tokens::{Elevation, Radius, Size, Space, corner},
    },
    list::flat,
    roles, rows,
    tasks::{button, prop_row},
    theme::{PAGE_TITLE, Palette, display},
    widgets::{
        ButtonDisabled, COLUMN, badge, dot, hairline, list_and_panel, notice_bar, page_notices,
        page_shell, panel_frame, panel_top_beside_ask, pressable, screen_header, spaced_caps,
        split_geometry,
        state::{empty_state, error_state, loading_state},
        wide_page_shell,
    },
};
use chrono::{DateTime, Local, NaiveDate};
use rune::{El, Key, KeyEvent, TextEdit, Transition, Tx, col, el, row, text};
use rune_kit::{Kit, Menu, MenuItem, Placement, TextArea, TextInput};
use sidenote::core::{
    memory::{
        AcceptChoice, Basis, HistoryRow, MemoryEvent, MemoryFile, MemoryRecord, MemorySource,
        MemoryStore, MigrationCandidate, MigrationPreview, PendingProposal, ProposalOp,
        ProposalStatus, RecordStatus, RecordType, RevisionRequest,
    },
    normalize_search_text,
};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    io,
    rc::Rc,
};
pub(super) mod bulk;
pub(super) mod close_guard;
mod deck;
mod landing;
mod layout;
mod ledger;
mod matrix;
pub(super) mod settled;
#[cfg(test)]
mod unsaved_close_tests;

/// A claim not confirmed for this many days is suggested for review. Information only: age
/// never changes a claim.
const REVIEW_DAYS: i64 = 90;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Review,
    Conflicts,
    All,
    Accepted,
}

pub(super) fn proposal_tab(pp: &PendingProposal) -> Tab {
    if pp.proposal.op == ProposalOp::Supersede {
        Tab::Conflicts
    } else {
        Tab::Review
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    Active,
    NeedsReview,
    Retired,
}

impl Scope {
    fn saved_name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::NeedsReview => "review",
            Self::Retired => "retired",
        }
    }
}

/// What an automatic tab goes by when the next snapshot lands.
#[derive(Clone, Copy, Default)]
pub(super) enum AutoTab {
    #[default]
    Open,
    Diary(Option<NaiveDate>),
}

/// Before migration: the old text, or the claims that would be imported.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Before {
    Text,
    Candidates,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Retire,
    Forget,
}

#[derive(Clone)]
enum RecordWrite {
    Confirm,
    Retire,
    Forget,
    Undo(String),
}

pub struct MemState {
    pub meeting: Option<String>,
    pub settled: Vec<sidenote::core::settle::Row>,
    pub settle_all: bool,
    pub settle_meeting: Option<String>,
    pub settle_busy: bool,
    pub settle_toast_action: Option<(String, bool)>,
    pub settle_pending_toast: Option<(String, String, bool)>,
    pub bulk_busy: bool,
    pub(super) bulk_ask: Option<bulk::Request>,
    pub last_decision: Vec<(String, String)>,
    pub bulk_pending_toast: Option<(String, super::ToastKind, bool)>,
    pub bulk_toast_action: bool,
    diary_claim_only: bool,
    pub person: Option<String>,
    pub(super) person_menu: bool,
    person_query: TextEdit,
    ledger_cursor: usize,
    ledger_cache: RefCell<Option<ledger::CachedLedger>>,
    teams: sidenote::core::Teams,
    affiliations: sidenote::core::people::Affiliations,
    more_open: bool,
    pub filter_menu: bool,
    filters_loaded: bool,
    collapsed: Vec<RecordType>,
    kept_collapsed: Vec<KeptGroup>,
    history_open: bool,
    pub(super) comment_for: Option<String>,
    pub(super) comment: TextEdit,
    rewrites: HashMap<String, Rewrite>,
    earlier_wording: Option<String>,
    pub result: Option<String>,
    // The replacement methods invalidate the toolbar counts when these inputs change.
    projects: sidenote::core::Projects,
    pub records: Vec<MemoryRecord>,
    pub proposals: Vec<PendingProposal>,
    set_aside: usize,
    filter_count_cache: RefCell<Option<layout::CachedFilterCounts>>,
    layout_choice: layout::LayoutChoice,
    matrix_cursor: (usize, usize),
    matrix_notes: BTreeSet<String>,
    matrix_cache: RefCell<Option<matrix::CachedMatrix>>,
    pub events: Vec<MemoryEvent>,
    history: Vec<HistoryRow>,
    comments_not_used: Vec<(String, String)>,
    pub migrated: bool,
    pub accepted_at: Option<String>,
    pub preview: Option<MigrationPreview>,
    pub preview_running: bool,
    pub legacy: String,
    pub tab: Tab,
    pub(super) tab_auto: bool,
    pub(super) auto_tab: AutoTab,
    pub(super) kind: Option<RecordType>,
    pub scope: Scope,
    pub before: Before,
    pub search: TextEdit,
    pub project: Option<String>,
    pub project_menu: bool,
    pub cursor: Option<String>,
    pub(super) inbox_choice: Option<(String, usize)>,
    pub keyboard: bool,
    pub panel: bool,
    pub editing: bool,
    pub edit: TextEdit,
    pub edit_base: Option<MemoryRecord>,
    pub(super) edit_sent: Option<String>,
    pub editor_generation: u64,
    pub ask: Option<Ask>,
    /// Why an action failed, by record, proposal or `migration`.
    pub errors: HashMap<String, String>,
    record_retries: HashMap<String, RecordWrite>,
    pub(super) close_guard: close_guard::CloseGuard,
    pub notice: Option<String>,
    pub refresh_pending: bool,
    snapshot_loaded: bool,
    /// Set when Memory opens over a warm snapshot: keep rendering the held
    /// items while the background refresh runs instead of "Loading Memory...".
    warm_open: bool,
    refresh_generation: u64,
    refresh_again: Option<bool>,
    pub(super) refresh_error: Option<String>,
    prepare_after_refresh: bool,
    pub today: NaiveDate,
}

pub(super) struct CitationView {
    pub settle_all: bool,
    pub settle_meeting: Option<String>,
}

struct Rewrite {
    cancel: sidenote::core::ask::Cancel,
    next: Option<RevisionRequest>,
}

impl Default for MemState {
    fn default() -> Self {
        Self {
            meeting: None,
            settled: vec![],
            settle_all: false,
            settle_meeting: None,
            settle_busy: false,
            settle_toast_action: None,
            settle_pending_toast: None,
            bulk_busy: false,
            bulk_ask: None,
            last_decision: Vec::new(),
            bulk_pending_toast: None,
            bulk_toast_action: false,
            diary_claim_only: false,
            person: None,
            person_menu: false,
            person_query: TextEdit::default(),
            ledger_cursor: 0,
            ledger_cache: RefCell::new(None),
            teams: sidenote::core::Teams::default(),
            affiliations: sidenote::core::people::Affiliations::default(),
            more_open: false,
            filter_menu: false,
            filters_loaded: false,
            collapsed: vec![],
            kept_collapsed: vec![],
            history_open: false,
            comment_for: None,
            comment: TextEdit::default(),
            rewrites: HashMap::new(),
            earlier_wording: None,
            result: None,
            projects: sidenote::core::Projects::default(),
            records: Vec::new(),
            proposals: Vec::new(),
            set_aside: 0,
            filter_count_cache: RefCell::new(None),
            layout_choice: layout::LayoutChoice::Auto,
            matrix_cursor: (0, 0),
            matrix_notes: BTreeSet::new(),
            matrix_cache: RefCell::new(None),
            events: Vec::new(),
            history: Vec::new(),
            comments_not_used: Vec::new(),
            migrated: false,
            accepted_at: None,
            preview: None,
            preview_running: false,
            legacy: String::new(),
            tab: Tab::All,
            tab_auto: false,
            auto_tab: AutoTab::Open,
            kind: None,
            scope: Scope::Active,
            before: Before::Text,
            search: TextEdit::default(),
            project: None,
            project_menu: false,
            cursor: None,
            inbox_choice: None,
            keyboard: false,
            panel: false,
            editing: false,
            edit: TextEdit::default(),
            edit_base: None,
            edit_sent: None,
            editor_generation: 0,
            ask: None,
            errors: HashMap::new(),
            record_retries: HashMap::new(),
            close_guard: close_guard::CloseGuard::default(),
            notice: None,
            refresh_pending: false,
            snapshot_loaded: false,
            warm_open: false,
            refresh_generation: 0,
            refresh_again: None,
            refresh_error: None,
            prepare_after_refresh: false,
            today: Local::now().date_naive(),
        }
    }
}

fn parse_day(at: &str) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|t| t.with_timezone(&Local).date_naive())
}

fn needs_review(r: &MemoryRecord, today: NaiveDate) -> bool {
    match r.status {
        RecordStatus::Proposed => true,
        RecordStatus::Active => r
            .last_confirmed
            .as_deref()
            .and_then(parse_day)
            .is_none_or(|d| (today - d).num_days() > REVIEW_DAYS),
        _ => false,
    }
}

fn strip_claim_markup(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("[[") {
        out.push_str(&rest[..start]);
        match rest[start..].find("]]") {
            Some(end) => rest = &rest[start + end + 2..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out.replace(['*', '`'], "")
}

fn plain_multiline(text: &str) -> String {
    strip_claim_markup(text)
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A claim's text for a one-line row: no citation markup, no emphasis marks.
fn plain(text: &str) -> String {
    let stripped = strip_claim_markup(text);
    let first = stripped
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    first.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn kind_label(t: RecordType) -> &'static str {
    match t {
        RecordType::Person => "People",
        RecordType::Project => "Projects",
        RecordType::Decision => "Decisions",
        RecordType::Commitment => "Commitments",
        RecordType::Question => "Open questions",
        RecordType::Story => "Story",
    }
}

fn kind_one(t: RecordType) -> &'static str {
    match t {
        RecordType::Person => "Person",
        RecordType::Project => "Project",
        RecordType::Decision => "Decision",
        RecordType::Commitment => "Commitment",
        RecordType::Question => "Open question",
        RecordType::Story => "Story",
    }
}

const KINDS: [RecordType; 6] = [
    RecordType::Person,
    RecordType::Project,
    RecordType::Decision,
    RecordType::Commitment,
    RecordType::Question,
    RecordType::Story,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KeptGroup {
    Decisions,
    Plans,
    Facts,
    People,
}

const KEPT_GROUPS: [KeptGroup; 4] = [
    KeptGroup::Decisions,
    KeptGroup::Plans,
    KeptGroup::Facts,
    KeptGroup::People,
];

fn kept_group(t: RecordType) -> KeptGroup {
    match t {
        RecordType::Decision => KeptGroup::Decisions,
        RecordType::Commitment => KeptGroup::Plans,
        RecordType::Person => KeptGroup::People,
        RecordType::Project | RecordType::Story | RecordType::Question => KeptGroup::Facts,
    }
}

fn kept_group_label(g: KeptGroup) -> &'static str {
    match g {
        KeptGroup::Decisions => "Decisions",
        KeptGroup::Plans => "Plans",
        KeptGroup::Facts => "Facts",
        KeptGroup::People => "People",
    }
}

fn basis_name(b: Basis) -> &'static str {
    match b {
        Basis::OwnerConfirmed => "You confirmed it",
        Basis::SourceSupported => "Supported by a source",
        Basis::Inferred => "Inferred, not stated",
        Basis::Unknown => "Not known",
    }
}

fn status_name(s: RecordStatus) -> &'static str {
    match s {
        RecordStatus::Proposed => "Proposed",
        RecordStatus::Active => "Active",
        RecordStatus::Superseded => "Replaced",
        RecordStatus::Retired => "Retired",
        RecordStatus::Forgotten => "Forgotten",
    }
}

fn day_text(at: &str) -> String {
    parse_day(at).map_or_else(|| at.to_string(), |d| d.format("%-d %b %Y").to_string())
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn confirmed_text(r: &MemoryRecord) -> String {
    match r.last_confirmed.as_deref().and_then(parse_day) {
        Some(d) => format!("Confirmed {}", d.format("%-d %b")),
        None => "Not confirmed".to_string(),
    }
}

// ---- state ---------------------------------------------------------------------------------

#[derive(Default)]
pub(super) struct MemoryView {
    pub(super) file: sidenote::core::memory::MemoryFile,
    history: Vec<HistoryRow>,
    comments_not_used: Vec<(String, String)>,
}

impl MemoryView {
    fn set_aside(&self) -> usize {
        self.file
            .proposals
            .iter()
            .filter(|p| p.status == ProposalStatus::Rejected)
            .count()
    }

    pub(super) fn read(store: &MemoryStore) -> io::Result<Self> {
        let file = store.load()?;
        Ok(Self {
            history: store.history_rows(&file),
            comments_not_used: store.comments_not_used(&file),
            file: store.visible_file(file),
        })
    }
}

pub struct Snapshot {
    settled: Vec<sidenote::core::settle::Row>,
    mutation_generation: u64,
    projects: sidenote::core::Projects,
    teams: sidenote::core::Teams,
    file: MemoryView,
    preview: Option<MigrationPreview>,
    legacy: String,
}

impl Snapshot {
    fn read(store: &MemoryStore, full: bool) -> io::Result<Self> {
        if full {
            store.list_pending_proposals()?;
        }
        // Reconciliation can publish its own mutations before the snapshot read begins.
        let mutation_generation = sidenote::core::mutation_generation();
        let projects = sidenote::core::TaskStore::new(store.root.clone()).load_projects()?;
        let teams = sidenote::core::TaskStore::new(store.root.clone())
            .load_teams()
            .unwrap_or_default();
        let file = MemoryView::read(store)?;
        let (preview, legacy) = if file.file.migration.is_some() {
            (None, String::new())
        } else {
            (Some(store.preview_migration()?), store.company_memory()?)
        };
        let settled =
            sidenote::core::settle::Store::new(store.root.clone(), sidenote::core::meetings_dir())
                .history()?;
        Ok(Self {
            settled,
            mutation_generation,
            projects,
            teams,
            file,
            preview,
            legacy,
        })
    }
}

impl MemState {
    fn begin_refresh(&mut self, full: bool) -> Option<u64> {
        self.notice = None;
        if self.refresh_pending {
            self.refresh_again = Some(self.refresh_again.unwrap_or(false) || full);
            return None;
        }
        self.refresh_generation += 1;
        self.refresh_pending = true;
        self.refresh_error = None;
        Some(self.refresh_generation)
    }

    fn finish_refresh(
        &mut self,
        generation: u64,
        mutation_generation: u64,
        result: Result<Snapshot, String>,
    ) -> Option<bool> {
        if generation != self.refresh_generation {
            return None;
        }
        self.refresh_pending = false;
        let again = self.refresh_again.take();
        match result {
            Ok(snapshot) => {
                // A follow-up refresh keeps the held items on screen.
                if snapshot.mutation_generation != mutation_generation || again.is_some() {
                    return Some(again.unwrap_or(false));
                }
                self.warm_open = false;
                self.apply_snapshot(snapshot);
            }
            Err(error) => {
                self.warm_open = false;
                self.refresh_error = Some(error);
            }
        }
        again
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot) {
        self.today = Local::now().date_naive();
        self.settled = snapshot.settled;
        self.replace_projects(snapshot.projects);
        self.teams = snapshot.teams;
        self.invalidate_filter_counts();
        self.project = self.project.as_deref().map(|n| self.projects.resolve(n));
        self.person = self.person.as_deref().map(|n| self.owner_name(n));
        self.apply_file(snapshot.file);
        self.preview = snapshot.preview;
        self.legacy = snapshot.legacy;
        if !self.migrated {
            self.tab = Tab::All;
        } else if std::mem::take(&mut self.tab_auto) {
            self.tab = match self.auto_tab {
                AutoTab::Diary(day) => super::diary::link_tab(&self.proposals, day),
                AutoTab::Open if self.proposals.is_empty() => Tab::Accepted,
                AutoTab::Open => Tab::Review,
            };
        }
        if !self.editing && self.cursor.as_ref().is_some_and(|c| !self.has_target(c)) {
            self.cursor = None;
            self.panel = false;
            self.editing = false;
        }
    }

    pub(super) fn matches_view(&self, view: &MemoryView) -> bool {
        self.history == view.history
            && self.comments_not_used == view.comments_not_used
            && self.migrated == view.file.migration.is_some()
            && self.accepted_at.as_deref()
                == view
                    .file
                    .migration
                    .as_ref()
                    .map(|migration| migration.accepted_at.as_str())
            && self.records == view.file.records
            && self.events == view.file.events
            && self.set_aside == view.set_aside()
            && self.proposals.iter().eq(view
                .file
                .proposals
                .iter()
                .filter(|p| p.status == ProposalStatus::Pending))
    }

    #[cfg(test)]
    pub(super) fn queued_refresh(&self) -> Option<bool> {
        self.refresh_again
    }

    pub(super) fn apply_file(&mut self, view: MemoryView) -> bool {
        let set_aside = view.set_aside();
        let changed = !self.snapshot_loaded
            || self.history != view.history
            || self.comments_not_used != view.comments_not_used;
        self.snapshot_loaded = true;
        self.history = view.history;
        self.comments_not_used = view.comments_not_used;
        let file = view.file;
        self.migrated = file.migration.is_some();
        self.accepted_at = file.migration.as_ref().map(|m| m.accepted_at.clone());
        let changed = self.replace_entries_with_count(file, set_aside) || changed;
        if let Some(id) = &self.comment_for
            && !self.proposals.iter().any(|p| p.proposal.id == *id)
        {
            self.cancel_comment();
            return true;
        }
        changed
    }

    pub(super) fn replace_entries(&mut self, file: MemoryFile) -> bool {
        // Project merge supplies an unfiltered file. Hide the total until the next visible read.
        self.replace_entries_with_count(file, 0)
    }

    fn replace_entries_with_count(&mut self, file: MemoryFile, set_aside: usize) -> bool {
        let proposals: Vec<_> = file
            .proposals
            .into_iter()
            .filter(|p| p.status == ProposalStatus::Pending)
            .collect();
        let changed = self.records != file.records || self.proposals != proposals;
        if changed {
            self.invalidate_filter_counts();
        }
        let changed = changed || self.set_aside != set_aside;
        self.set_aside = set_aside;
        self.records = file.records;
        self.proposals = proposals;
        self.events = file.events;
        changed
    }

    pub(super) fn replace_record(&mut self, id: &str, record: &MemoryRecord) {
        if let Some(existing) = self.records.iter_mut().find(|r| r.id == id)
            && *existing != *record
        {
            *existing = record.clone();
            self.invalidate_filter_counts();
        }
    }

    pub(super) fn replace_projects(&mut self, projects: sidenote::core::Projects) -> bool {
        let changed = self.projects != projects;
        self.projects = projects;
        if changed {
            self.invalidate_filter_counts();
        }
        changed
    }

    fn invalidate_filter_counts(&mut self) {
        *self.filter_count_cache.get_mut() = None;
        *self.matrix_cache.get_mut() = None;
        *self.ledger_cache.get_mut() = None;
    }

    /// Copies the roster the app already loaded, so a Memory read never waits for Git.
    pub(super) fn set_affiliations(&mut self, affiliations: sidenote::core::people::Affiliations) {
        self.affiliations = affiliations;
        self.bulk_ask = None;
        self.invalidate_filter_counts();
    }

    pub(super) fn owner_name(&self, name: &str) -> String {
        self.affiliations.owner_name(name, &self.teams)
    }

    pub(super) fn person_matches(&self, people: &[String]) -> bool {
        self.person.as_ref().is_none_or(|chosen| {
            let key = sidenote::core::people::key(&self.owner_name(chosen));
            people
                .iter()
                .any(|name| sidenote::core::people::key(&self.owner_name(name)) == key)
        })
    }

    pub(super) fn dirty_proposal(&self) -> Option<&PendingProposal> {
        let id = self.comment_for.as_ref()?;
        self.proposals.iter().find(|p| {
            p.proposal.id == *id && self.comment.text != p.comment.as_deref().unwrap_or_default()
        })
    }

    pub(super) fn cancel_comment(&mut self) {
        self.comment_for = None;
        self.comment = TextEdit::default();
        self.notice = None;
    }

    fn can_show_empty(&self) -> bool {
        // A warm reopen keeps the loaded empty state on screen while it refreshes.
        self.snapshot_loaded
            && (!self.refresh_pending || self.warm_open)
            && self.refresh_error.is_none()
    }

    fn layout(&self) -> layout::EffectiveLayout {
        layout::effective_layout(self.layout_choice, self.tab, self.person.is_some())
    }

    pub fn typing(&self) -> bool {
        self.edit.focused
            || self.comment.focused
            || (self.person_menu && self.person_query.focused)
            || (self.search.focused && self.dirty_proposal().is_none())
    }

    fn has_target(&self, id: &str) -> bool {
        self.records.iter().any(|r| r.id == id)
            || self.proposals.iter().any(|p| p.proposal.id == id)
            || self
                .preview
                .as_ref()
                .is_some_and(|v| v.candidates.iter().any(|c| c.record.id == id))
    }

    pub(super) fn record(&self, id: &str) -> Option<&MemoryRecord> {
        self.records.iter().find(|r| r.id == id).or_else(|| {
            self.edit_base
                .as_ref()
                .filter(|r| self.editing && r.id == id)
        })
    }

    fn record_matches_tab(&self, r: &MemoryRecord, tab: Tab) -> bool {
        match if tab == Tab::Accepted {
            Scope::Active
        } else {
            self.scope
        } {
            Scope::Active => r.status == RecordStatus::Active,
            Scope::NeedsReview => needs_review(r, self.today),
            Scope::Retired => matches!(r.status, RecordStatus::Retired | RecordStatus::Superseded),
        }
    }

    fn record_matches_filters(&self, r: &MemoryRecord, query: &str) -> bool {
        self.record_matches_filters_in(r, query, true)
    }

    fn record_matches_filters_in(&self, r: &MemoryRecord, query: &str, use_person: bool) -> bool {
        let text = r.text.as_deref().unwrap_or_default();
        r.status != RecordStatus::Forgotten
            && !text.is_empty()
            && self.kind.is_none_or(|kind| r.record_type == kind)
            && self
                .project
                .as_ref()
                .is_none_or(|p| r.project.as_deref() == Some(p.as_str()))
            && (!use_person || self.person_matches(&r.people))
            && self.matches_query(r, query)
            && self.matches_meeting(&r.sources)
    }

    fn shown_proposals(&self, kind: Option<RecordType>) -> impl Iterator<Item = &PendingProposal> {
        self.shown_proposals_in(kind, true)
    }

    fn shown_proposals_in(
        &self,
        kind: Option<RecordType>,
        use_person: bool,
    ) -> impl Iterator<Item = &PendingProposal> {
        self.proposals.iter().filter(move |pp| {
            kind.is_none_or(|kind| pp.proposal.record_type == kind)
                && (!use_person || self.person_matches(&pp.proposal.people))
                && self.matches_meeting(&pp.proposal.sources)
        })
    }

    /// An empty meeting id means facts with no meeting source.
    fn matches_meeting(&self, sources: &[MemorySource]) -> bool {
        if self.meeting.as_deref() == Some("") {
            return deck::first_meeting_id(sources).is_empty();
        }
        self.meeting.as_ref().is_none_or(|id| sources.iter().any(|s| matches!(s,MemorySource::Meeting{reference} if reference == &format!("[[{id}]]") || reference.starts_with(&format!("[[{id}@")))))
    }
    fn search_query(&self) -> String {
        normalize_search_text(&self.search.text)
    }

    fn matches_query(&self, r: &MemoryRecord, q: &str) -> bool {
        q.is_empty()
            || r.text
                .as_deref()
                .is_some_and(|text| normalize_search_text(text).contains(q))
            || r.project.as_deref().is_some_and(|p| {
                self.projects
                    .project_matches_query(p, self.search.text.trim())
            })
            || r.people
                .iter()
                .any(|p| normalize_search_text(p).contains(q))
    }

    #[cfg(test)]
    pub fn shown_ids(&self) -> Vec<String> {
        self.shown_ids_in(&[])
    }

    pub(super) fn shown_ids_in(&self, meetings: &[sidenote::core::Meeting]) -> Vec<String> {
        if !self.migrated {
            return match (self.before, &self.preview) {
                (Before::Candidates, Some(v)) => {
                    v.candidates.iter().map(|c| c.record.id.clone()).collect()
                }
                _ => Vec::new(),
            };
        }
        let waiting: Vec<_> = layout::proposals(self, self.kind).collect();
        let deck = layout::shows_deck(self);
        let waiting = if deck && layout::pending_only(self.tab) {
            deck::ordered(waiting, meetings)
        } else {
            waiting
        };
        let mut ids: Vec<_> = waiting.iter().map(|pp| pp.proposal.id.clone()).collect();
        if !layout::pending_only(self.tab) {
            ids.extend(
                self.sorted_records()
                    .iter()
                    .filter(|r| {
                        if self.tab == Tab::Accepted {
                            !self.kept_collapsed.contains(&kept_group(r.record_type))
                        } else {
                            !self.collapsed.contains(&r.record_type)
                        }
                    })
                    .map(|r| r.id.clone()),
            );
        }
        ids
    }

    fn sorted_records(&self) -> Vec<&MemoryRecord> {
        let query = self.search_query();
        let mut v: Vec<&MemoryRecord> = self
            .records
            .iter()
            .filter(|r| {
                self.record_matches_tab(r, self.tab) && self.record_matches_filters(r, &query)
            })
            .collect();
        if self.tab == Tab::Accepted {
            v.sort_by_key(|r| {
                KEPT_GROUPS
                    .iter()
                    .position(|g| *g == kept_group(r.record_type))
            });
        } else {
            v.sort_by_key(|r| KINDS.iter().position(|k| *k == r.record_type));
        }
        v
    }

    fn projects(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .records
            .iter()
            .filter(|r| r.status != RecordStatus::Forgotten)
            .filter_map(|r| r.project.clone())
            .collect();
        v.sort();
        v.dedup();
        v
    }
}

impl State {
    pub(super) fn memory_store(&self) -> MemoryStore {
        MemoryStore::new(self.store.root.clone())
    }

    fn block_comment_change(&mut self, proposal: Option<&str>) -> bool {
        let blocked = proposal.is_none_or(|id| self.memory.comment_for.as_deref() == Some(id))
            && self.memory.dirty_proposal().is_some();
        if blocked {
            self.memory.notice = Some("Save or cancel your comment first".into());
        }
        blocked
    }

    /// One reconcile-and-load worker, with at most one coalesced follow-up request.
    pub fn refresh_memory(&mut self, full: bool) {
        let Some(generation) = self.memory.begin_refresh(full) else {
            return;
        };
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        let store = self.memory_store();
        let result = std::thread::Builder::new()
            .name("memory-refresh".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| Snapshot::read(&store, full))
                .map_err(|_| "The Memory update stopped. Reopen Memory or Diary to try again.".into())
                .and_then(|r| {
                    r.map_err(|_| {
                        "Could not update Memory. Previous data is kept. Reopen Memory or Diary to try again."
                            .into()
                    })
                });
                let _ = events.send(super::Event::MemoryRefreshed {
                    generation,
                    worker: std::thread::current().id(),
                    result: result.map(Box::new),
                });
                if let Some(waker) = waker {
                    waker();
                }
            });
        if result.is_err() {
            self.memory.refresh_pending = false;
            self.memory.warm_open = false;
            self.memory.refresh_error = Some(
                "Could not start the Memory update. Reopen Memory or Diary to try again.".into(),
            );
        }
    }

    pub fn memory_refreshed(&mut self, generation: u64, result: Result<Snapshot, String>) {
        if generation != self.memory.refresh_generation {
            return;
        }
        if !self.config.features.memory {
            self.memory.refresh_pending = false;
            self.memory.warm_open = false;
            self.memory.refresh_again = None;
            self.memory.prepare_after_refresh = false;
            return;
        }
        let again =
            self.memory
                .finish_refresh(generation, sidenote::core::mutation_generation(), result);
        bulk::drop_stale_ask(&mut self.memory);
        if let Some(full) = again {
            self.refresh_memory(full);
        } else if self.memory.refresh_error.is_none()
            && std::mem::take(&mut self.memory.prepare_after_refresh)
            && self.on_memory()
        {
            self.select_initial_proposal();
            self.migration_prepare(false);
        }
    }

    fn select_initial_proposal(&mut self) {
        let (_, _, overlay) = split_geometry(self, true);
        let m = &mut self.memory;
        if overlay
            || !m.migrated
            || m.tab != Tab::Review
            || m.layout() != layout::EffectiveLayout::List
            || m.panel
            || m.editing
            || m.dirty_proposal().is_some()
            || m.keyboard
            || m.settle_all
        {
            return;
        }
        let selected = layout::proposals(m, m.kind)
            .find(|pp| {
                let pr = &pp.proposal;
                if let Some(id) = &m.cursor {
                    return &pr.id == id;
                }
                !unapplied_comment(pp)
                    && (pr.op == ProposalOp::Add
                        || pr
                            .target_id
                            .as_deref()
                            .and_then(|id| m.record(id))
                            .is_some_and(|r| pr.matches_target_version(r)))
            })
            .map(|pp| pp.proposal.id.clone());
        if let Some(id) = selected {
            m.cursor = Some(id);
            m.panel = true;
        }
    }

    pub fn on_memory(&self) -> bool {
        self.memory_open && self.view.is_base() && self.selected.is_none()
    }

    pub(super) fn memory_citation_view(&self) -> CitationView {
        CitationView {
            settle_all: self.memory.settle_all,
            settle_meeting: self.memory.settle_meeting.clone(),
        }
    }

    pub fn open_memory(&mut self) {
        self.open_memory_with(None);
    }

    pub(super) fn open_memory_with(&mut self, restore: Option<CitationView>) {
        if !self.config.features.memory {
            return;
        }
        self.go_home();
        self.memory_open = true;
        if !self.memory.filters_loaded {
            let prefs = sidenote::core::UiPrefs::load(&self.store.root);
            if prefs.memory_pending {
                self.memory.tab = Tab::Review;
                self.memory.tab_auto = false;
            } else if self.memory.snapshot_loaded {
                self.memory.tab = if self.memory.proposals.is_empty() {
                    Tab::Accepted
                } else {
                    Tab::Review
                };
                self.memory.tab_auto = false;
            } else {
                self.memory.tab = Tab::Accepted;
                self.memory.tab_auto = true;
            }
            self.memory.kind = prefs.memory_kind;
            self.memory.scope = match prefs.memory_scope.as_str() {
                "review" => Scope::NeedsReview,
                "retired" => Scope::Retired,
                _ => Scope::Active,
            };
            self.memory.project = prefs.memory_project;
            self.memory.meeting = prefs.memory_meeting;
            self.memory.filters_loaded = true;
        }
        self.memory.more_open = false;
        self.memory.bulk_ask = None;
        self.memory.diary_claim_only = false;
        self.memory.settle_all = false;
        self.memory.settle_meeting = None;
        if let Some(view) = restore {
            match view.settle_meeting {
                Some(id) if self.meetings.iter().any(|m| m.id == id) => {
                    self.memory.settle_all = view.settle_all;
                    self.memory.settle_meeting = Some(id);
                }
                Some(_) => {}
                None => self.memory.settle_all = view.settle_all,
            }
        }
        self.memory.panel = self.memory.editing || self.memory.dirty_proposal().is_some();
        if self.memory.snapshot_loaded {
            self.select_initial_proposal();
        }
        self.memory.prepare_after_refresh = true;
        self.memory.warm_open = self.memory.snapshot_loaded;
        self.refresh_memory(true);
    }

    /// Saves only the fields `set` writes, so filters a Diary link set for this visit stay unsaved.
    fn save_memory_choice(&mut self, set: impl FnOnce(&mut sidenote::core::UiPrefs)) {
        let mut prefs = sidenote::core::UiPrefs::load(&self.store.root);
        set(&mut prefs);
        if prefs.save(&self.store.root).is_err() {
            self.memory.notice = Some("Could not remember filters on this PC.".into());
        }
    }

    fn set_memory_kind(&mut self, kind: Option<RecordType>) {
        if self.change_memory_filters(|m| m.kind = kind) {
            self.close_record();
            self.save_memory_choice(|prefs| prefs.memory_kind = kind);
        }
    }

    fn set_memory_project(&mut self, project: Option<String>) {
        if self.change_memory_filters(|m| m.project.clone_from(&project)) {
            self.save_memory_choice(|prefs| prefs.memory_project = project);
        }
    }

    fn clear_memory_meeting(&mut self) {
        if self.change_memory_filters(|m| m.meeting = None) {
            self.save_memory_choice(|prefs| prefs.memory_meeting = None);
        }
    }

    fn set_memory_scope(&mut self, scope: Scope) {
        if self.change_memory_filters(|m| {
            m.tab = Tab::All;
            m.scope = scope;
        }) {
            self.save_memory_choice(|prefs| {
                prefs.memory_pending = false;
                prefs.memory_scope = scope.saved_name().into();
            });
        }
    }

    fn set_memory_layout(&mut self, choice: layout::LayoutChoice) {
        if self.memory.layout_choice == choice {
            return;
        }
        if self.block_comment_change(None) {
            return;
        }
        if self.memory.editing {
            self.close_record();
            return;
        }
        self.memory.layout_choice = choice;
        self.reconcile_memory_selection();
    }

    pub(super) fn set_memory_view(&mut self, tab: Tab) {
        self.memory.tab_auto = false;
        let unchanged = self.memory.tab == tab && !self.memory.diary_claim_only;
        if (unchanged || self.change_memory_filters(|m| m.tab = tab))
            && matches!(tab, Tab::All | Tab::Review | Tab::Accepted)
        {
            self.save_memory_choice(|prefs| prefs.memory_pending = tab == Tab::Review);
        }
    }

    /// Switches to `tab` with everything in it listed, whatever filters were left on.
    pub(super) fn show_memory_unfiltered(&mut self, tab: Tab) {
        let clear_kind = self.memory.kind.is_some();
        if self.change_memory_filters(|m| {
            m.tab = tab;
            m.kind = None;
            m.project = None;
            m.meeting = None;
            m.person = None;
            m.search = TextEdit::default();
        }) {
            self.save_memory_choice(|prefs| {
                if tab != Tab::Conflicts {
                    prefs.memory_pending = tab == Tab::Review;
                }
                if clear_kind {
                    prefs.memory_kind = None;
                }
                prefs.memory_project = None;
                prefs.memory_meeting = None;
            });
        }
    }

    fn change_memory_filters(&mut self, change: impl FnOnce(&mut MemState)) -> bool {
        if self.block_comment_change(None) {
            return false;
        }
        self.memory.filter_menu = false;
        if self.memory.editing {
            self.close_record();
            return false;
        }
        self.memory.diary_claim_only = false;
        self.memory.tab_auto = false;
        change(&mut self.memory);
        self.reconcile_memory_selection();
        true
    }

    fn reconcile_memory_selection(&mut self) {
        if self.memory.editing {
            return;
        }
        if self
            .memory
            .cursor
            .as_ref()
            .is_some_and(|id| !self.memory.shown_ids_in(&self.meetings).contains(id))
        {
            self.close_record();
            self.memory.cursor = None;
            self.memory.keyboard = false;
        }
    }

    fn clear_diary_claim_scope(&mut self) {
        if !self.block_comment_change(None) {
            self.memory.diary_claim_only = false;
            self.reconcile_memory_selection();
        }
    }

    pub fn open_record(&mut self, id: &str) {
        let diary_claim = self.check.diary_return.is_some()
            && self.memory.tab == Tab::All
            && self.memory.record(id).is_some();
        self.open_memory_detail(id, diary_claim);
    }

    fn open_memory_detail(&mut self, id: &str, diary_claim: bool) {
        let _ = self.try_open_memory_detail(id, diary_claim);
    }

    pub(super) fn try_open_memory_detail(&mut self, id: &str, diary_claim: bool) -> bool {
        if self.block_comment_change(None) {
            return false;
        }
        if self.memory.editing {
            self.memory.notice =
                Some("Your draft is kept. Save or cancel it before opening another claim.".into());
            return false;
        }
        self.memory.editor_generation += 1;
        self.memory.tab_auto = false;
        self.memory.diary_claim_only = diary_claim;
        if self.memory.cursor.as_deref() != Some(id) {
            self.memory.inbox_choice = None;
            self.memory.history_open = false;
        }
        self.memory.cursor = Some(id.to_string());
        self.memory.panel = true;
        self.memory.editing = false;
        self.memory.ask = None;
        self.memory.edit = TextEdit::default();
        true
    }

    pub fn close_record(&mut self) {
        if self.block_comment_change(None) {
            return;
        }
        if self.memory.editing {
            self.memory.notice =
                Some("Your draft is kept. Save or cancel it before closing.".into());
            return;
        }
        self.memory.comment.focused = false;
        self.memory.editor_generation += 1;
        self.memory.panel = false;
        self.memory.editing = false;
        self.memory.ask = None;
        self.memory.edit = TextEdit::default();
    }

    fn memory_done(&mut self, key: &str, result: std::io::Result<()>) -> bool {
        match result {
            Ok(()) => {
                self.memory.errors.remove(key);
                self.refresh_memory(false);
                true
            }
            Err(e) => {
                self.memory.errors.insert(
                    key.to_string(),
                    sidenote::core::validation_message(&e)
                        .unwrap_or_else(|| super::edit_worker::SaveError::from(&e).message())
                        .into(),
                );
                false
            }
        }
    }

    pub fn memory_confirm(&mut self, id: &str) {
        let r = MemoryStore::default().confirm_record(id);
        self.record_saved(id, RecordWrite::Confirm, r);
    }

    pub fn memory_retire(&mut self, id: &str) {
        // Runtime fixtures can invoke this action without a native window turn.
        #[cfg(target_os = "linux")]
        let _budget = sidenote::core::UiLockBudget::begin();
        let r = MemoryStore::default().retire_record(id);
        if self.memory.cursor.as_deref() == Some(id) {
            self.memory.ask = None;
        }
        self.record_saved(id, RecordWrite::Retire, r);
    }

    pub fn memory_forget(&mut self, id: &str) {
        let r = MemoryStore::default().forget_record(id);
        let is_open = self.memory.panel && self.memory.cursor.as_deref() == Some(id);
        if is_open {
            self.memory.ask = None;
        }
        if self.record_saved(id, RecordWrite::Forget, r) && is_open {
            self.close_record();
        }
    }

    fn record_saved(&mut self, id: &str, write: RecordWrite, result: io::Result<()>) -> bool {
        if self.memory_done(id, result) {
            self.memory.record_retries.remove(id);
            true
        } else {
            self.memory.record_retries.insert(id.into(), write);
            false
        }
    }

    fn retry_record(&mut self, id: &str, tx: &mut Tx) {
        if !self.memory.errors.contains_key(id) {
            return;
        }
        match self.memory.record_retries.get(id).cloned() {
            Some(RecordWrite::Confirm) => self.memory_confirm(id),
            Some(RecordWrite::Retire) => self.memory_retire(id),
            Some(RecordWrite::Forget) => self.memory_forget(id),
            Some(RecordWrite::Undo(at)) => self.memory_undo(id, &at, tx),
            None if self.memory.editing && self.memory.cursor.as_deref() == Some(id) => {
                let text = self
                    .memory
                    .edit_sent
                    .clone()
                    .unwrap_or_else(|| self.memory.edit.text.clone());
                self.save_memory_text(text);
            }
            None => {}
        }
    }

    pub fn cancel_memory_edit(&mut self) {
        if let Some(id) = &self.memory.cursor {
            self.memory.errors.remove(id);
            self.memory.record_retries.remove(id);
        }
        self.memory.notice = None;
        self.memory.editor_generation += 1;
        self.memory.editing = false;
        self.memory.edit = TextEdit::default();
        self.memory.edit_base = None;
        self.memory.edit_sent = None;
    }
    pub fn memory_edit_start(&mut self, id: &str) {
        if self.memory.editing || self.memory.cursor.as_deref() != Some(id) {
            return;
        }
        let Some(text) = self.memory.record(id).and_then(|r| r.text.clone()) else {
            return;
        };
        self.memory.editor_generation += 1;
        self.memory.edit_base = self.memory.record(id).cloned();
        self.memory.edit_sent = None;
        self.memory.edit = TextEdit::new(&text);
        self.memory.edit.focused = true;
        self.memory.editing = true;
        self.memory.ask = None;
    }

    pub fn memory_edit_save(&mut self) {
        self.save_memory_text(self.memory.edit.text.clone());
    }

    fn save_memory_text(&mut self, text: String) {
        let Some(id) = self.memory.cursor.clone() else {
            return;
        };
        if self.edit_busy {
            return;
        }
        self.memory.record_retries.remove(&id);
        if text.trim().is_empty() {
            self.memory.edit_sent = None;
            self.memory
                .errors
                .insert(id, "A claim needs some text.".into());
            return;
        }
        let Some(base) = self.memory.edit_base.clone() else {
            return;
        };
        debug_assert_eq!(self.memory.cursor.as_deref(), Some(base.id.as_str()));
        if self.memory.cursor.as_deref() != Some(base.id.as_str()) {
            return;
        }
        self.memory.edit_sent = Some(text.clone());
        self.publish_edit(super::edit_worker::Job::Memory {
            store: self.memory_store(),
            base: Box::new(base),
            text,
            session: self.memory.editor_generation,
        });
    }

    pub fn proposal_accept(&mut self, shown: &PendingProposal, choice: AcceptChoice) {
        self.decide_proposal(&shown.proposal.id, |s| s.accept_shown_commit(shown, choice));
    }

    pub fn proposal_reject(&mut self, id: &str) {
        self.decide_proposal(id, |s| s.reject_proposal_commit(id));
    }

    fn decide_proposal(
        &mut self,
        id: &str,
        decide: impl FnOnce(&MemoryStore) -> io::Result<sidenote::core::memory::CommitOutcome>,
    ) {
        if self.memory.bulk_busy || self.block_comment_change(Some(id)) {
            return;
        }
        self.cancel_rewrite(id);
        let store = self.memory_store();
        match decide(&store) {
            Ok(out) => {
                let warn = out
                    .export_error
                    .map(|err| format!("Saved decision; company.md export failed: {err}"));
                if self.memory_done(id, Ok(())) {
                    self.memory.inbox_choice = None;
                    bulk::remember(&mut self.memory, out.undo);
                } else {
                    self.refresh_memory(false);
                }
                if let Some(msg) = warn {
                    self.memory.notice = Some(msg);
                }
            }
            Err(err) => {
                self.memory_done(id, Err(err));
                self.refresh_memory(false);
            }
        }
    }
    pub fn memory_undo(&mut self, record: &str, at: &str, tx: &mut Tx) {
        if self.memory.bulk_busy {
            return;
        }
        if let Some(id) = self
            .memory
            .events
            .iter()
            .find(|e| e.record_id == record && e.at == at)
            .and_then(|e| e.proposal_id.clone())
        {
            self.cancel_rewrite(&id);
        }
        let result = MemoryStore::default().undo_event(record, at);
        if self.record_saved(record, RecordWrite::Undo(at.into()), result) {
            self.memory
                .last_decision
                .retain(|(id, when)| !(id == record && when == at));
            self.memory.result = None;
            self.show_toast("Change undone. The previous memory is restored.", tx);
        }
    }
    pub fn memory_comment_save(&mut self, id: &str) {
        if self.memory.comment_for.as_deref() != Some(id) {
            return;
        }
        self.cancel_rewrite(id);
        match self
            .memory_store()
            .comment_proposal(id, &self.memory.comment.text)
        {
            Ok(request) => {
                self.memory_done(id, Ok(()));
                self.memory.cancel_comment();
                if let Some(request) = request {
                    self.start_rewrite(id, request);
                }
            }
            Err(error) => {
                self.memory_done(id, Err(error));
            }
        }
    }

    pub(super) fn cancel_rewrite(&mut self, id: &str) {
        if let Some(worker) = self.memory.rewrites.get_mut(id) {
            worker.cancel.stop();
            worker.next = None;
        }
    }

    pub(super) fn stop_memory_rewrites(&mut self) {
        for worker in self.memory.rewrites.values_mut() {
            worker.cancel.stop();
            worker.next = None;
        }
    }

    pub(super) fn start_rewrite(&mut self, id: &str, request: RevisionRequest) {
        if !self.config.features.memory {
            return;
        }
        if let Some(worker) = self.memory.rewrites.get_mut(id) {
            worker.next = Some(request);
            return;
        }
        let cancel = sidenote::core::ask::Cancel::new();
        self.memory.rewrites.insert(
            id.into(),
            Rewrite {
                cancel: cancel.clone(),
                next: None,
            },
        );
        let id = id.to_owned();
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        MemoryStore::default().spawn_rewrite(request, cancel, move |result| {
            let _ = events.send(super::Event::MemoryRewritten { id, result });
            if let Some(waker) = waker {
                waker();
            }
        });
    }

    pub(super) fn memory_rewritten(&mut self, id: &str, result: Result<bool, &'static str>) {
        let Some(worker) = self.memory.rewrites.remove(id) else {
            return;
        };
        if let Some(next) = worker.next {
            self.start_rewrite(id, next);
        } else if !worker.cancel.stopped()
            && let Err(error) = result
        {
            self.memory.errors.insert(id.into(), error.into());
        }
        self.refresh_memory(false);
    }

    pub fn migration_accept(&mut self) {
        if !self.config.features.memory || self.memory.preview_running {
            return;
        }
        let Some(fingerprint) = self
            .memory
            .preview
            .as_ref()
            .map(|p| p.source_fingerprint.clone())
        else {
            return;
        };
        let r = MemoryStore::default()
            .accept_migration(&fingerprint)
            .map(|_| ());
        if self.memory_done("migration", r) {
            self.memory.tab = Tab::All;
            self.close_record();
        }
    }

    pub fn migration_prepare(&mut self, force: bool) {
        if !self.config.features.memory
            || self.memory.migrated
            || self.memory.preview_running
            || (!force && self.memory.preview.as_ref().is_some_and(|p| p.prepared))
        {
            return;
        }
        self.memory.preview_running = true;
        self.memory.errors.remove("migration");
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        let store = self.memory_store();
        std::thread::spawn(move || {
            let result = store
                .prepare_migration(force)
                .map(|_| ())
                .map_err(|e| super::edit_worker::SaveError::from(&e).message().into());
            let _ = events.send(super::Event::MigrationPrepared(result));
            if let Some(waker) = waker {
                waker();
            }
        });
    }
}

// ---- rows ----------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Lay {
    compact: bool,
}

fn status_badge(s: RecordStatus, p: Palette) -> El {
    match s {
        RecordStatus::Active => badge("Active", p.ok, Some(p.okbg)),
        RecordStatus::Proposed => badge("Proposed", p.open, Some(p.chip)),
        RecordStatus::Superseded => badge("Replaced", p.faint, Some(p.chip)),
        RecordStatus::Retired => badge("Retired", p.faint, Some(p.chip)),
        RecordStatus::Forgotten => badge("Forgotten", p.faint, Some(p.chip)),
    }
}

fn row_shell(
    content: El,
    key: String,
    name: String,
    selected: bool,
    at_cursor: bool,
    id: String,
    p: Palette,
) -> El {
    let proposal = key.starts_with("mprop-");
    let mut line = pressable(content)
        .key(key)
        .label(name)
        .w_full()
        .px(if proposal { Space::X0 } else { Space::X8 })
        .radius(corner(Radius::ROW))
        .hover(p.chip)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if s.try_open_memory_detail(&id, s.memory.diary_claim_only) {
                super::ask::blur_other(tx);
            }
        });
    if selected && proposal {
        line = line.fill(p.sel);
    } else if selected {
        line = line
            .fill(p.sel)
            .child(el().w(Space::X2).h(18.0).radius(1.0).fill(p.ink).pin(
                Some(0.0),
                Some(Space::X10),
                None,
                None,
            ));
    } else if at_cursor {
        line = line
            .fill(p.chip)
            .outline(Elevation::RING_SPREAD, 0.0, p.line);
    }
    line
}

const KEPT_META: roles::Role = roles::Role {
    lh: roles::CAPTION.lh,
    ..roles::SMALL
};

fn record_row(m: &MemState, r: &MemoryRecord, width: f32, edit_busy: bool, p: Palette) -> El {
    let at_cursor = m.cursor.as_deref() == Some(r.id.as_str());
    let cursor = if m.panel && at_cursor {
        rows::Cursor::Selected
    } else if m.keyboard && at_cursor {
        rows::Cursor::Keyboard
    } else {
        rows::Cursor::Rest
    };
    let kind = if matches!(r.status, RecordStatus::Retired | RecordStatus::Superseded) {
        rows::Record::Settled
    } else if r.record_type == RecordType::Question {
        rows::Record::Question
    } else {
        rows::Record::Claim
    };
    let claim = plain(r.text.as_deref().unwrap_or_default());
    let mut details = Vec::new();
    details.extend(r.project.iter().cloned());
    details.push(confirmed_text(r));
    if r.sources.len() >= 2 {
        details.push(plural(r.sources.len(), "source", "sources"));
    }
    let id = r.id.clone();
    if m.tab == Tab::Accepted && !m.errors.contains_key(&id) {
        let when = r
            .last_confirmed
            .as_deref()
            .and_then(parse_day)
            .map_or_else(String::new, |d| d.format("%-d %b").to_string());
        let bg = match cursor {
            rows::Cursor::Selected | rows::Cursor::Keyboard | rows::Cursor::Hover => p.sel,
            rows::Cursor::Rest => rune::Color::TRANSPARENT,
        };
        let row_el = row()
            .mx(-Space::X10)
            .h(Size::MEMORY_KEPT_ROW)
            .pl(Space::X32)
            .pr(Space::X10)
            .gap(Space::X10)
            .items_center()
            .radius(corner(Radius::ROW))
            .fill(bg)
            .child(
                roles::CAPTION
                    .regular()
                    .line(
                        &claim,
                        if matches!(cursor, rows::Cursor::Selected) {
                            p.ink
                        } else {
                            p.body
                        },
                    )
                    .grow(1.0)
                    .shrink()
                    .help_when_truncated(&claim),
            )
            .children((!when.is_empty()).then(|| KEPT_META.line(when, p.faint)));
        let row_el = if matches!(cursor, rows::Cursor::Keyboard) {
            row_el.outline(Elevation::RING_SPREAD, 0.0, p.line)
        } else {
            row_el
        };
        return pressable(row_el)
            .focus_ring(Elevation::RING_SPREAD, 0.0, p.line)
            .key(format!("mrow-{id}"))
            .label(format!("Open the claim: {claim}"))
            .hover(p.sel)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if s.try_open_memory_detail(&id, s.memory.diary_claim_only) {
                    super::ask::blur_other(tx);
                }
            });
    }
    let save = if let Some(error) = m.errors.get(&id) {
        if m.editing && at_cursor && edit_busy && m.edit_sent.is_some() {
            rows::Save::Retrying
        } else {
            let retry_id = id.clone();
            rows::Save::RecordFailed(error, Rc::new(move |s, tx| s.retry_record(&retry_id, tx)))
        }
    } else {
        rows::Save::Idle
    };
    let data = rows::Row {
        title: &claim,
        cursor,
        interactive: true,
        save,
    };
    rows::record_row(data, &details.join(" · "), kind, width, p)
        .key(format!("mrow-{id}"))
        .label(format!("Open the claim: {claim}"))
        .on_press(move |s: &mut State| s.open_memory_detail(&id, s.memory.diary_claim_only))
}

fn inbox_copy(claim: &str, day: Option<NaiveDate>) -> (Option<&str>, &str) {
    let mut shown = claim.trim();
    if let Some(day) = day {
        for format in ["%Y-%m-%d", "%-d %b %Y", "%-d %b", "%B %-d, %Y"] {
            let prefix = day.format(format).to_string();
            if let Some(rest) = shown.strip_prefix(&prefix)
                && rest.starts_with([' ', ':', '—', '–'])
            {
                if format == "%-d %b"
                    && rest
                        .trim_start()
                        .bytes()
                        .take_while(u8::is_ascii_digit)
                        .count()
                        == 4
                {
                    continue;
                }
                let rest = rest.trim_start_matches([' ', ':', '—', '–', '-']);
                if !rest.is_empty() {
                    shown = rest;
                    break;
                }
            }
        }
    }
    for separator in ["\n", ": ", " — ", " – "] {
        if let Some((subject, question)) = shown.split_once(separator)
            && !subject.trim().is_empty()
            && question.trim().ends_with('?')
        {
            return (Some(subject.trim()), question.trim());
        }
    }
    (None, shown)
}

fn proposal_row(s: &State, pp: &PendingProposal, p: Palette) -> El {
    let m = &s.memory;
    let pr = &pp.proposal;
    let selected = m.panel && m.cursor.as_deref() == Some(pr.id.as_str());
    let at_cursor = m.keyboard && m.cursor.as_deref() == Some(pr.id.as_str()) && !selected;
    let claim = plain_multiline(pp.revision_text().unwrap_or(&pr.text));
    let day = parse_day(&pp.created_at);
    let (subject, question) = inbox_copy(&claim, day);
    let when = day.map_or(String::new(), |d| d.format("%-d %b").to_string());
    let copy = roles::Role {
        weight: 400.0,
        ..roles::COMPACT_SECTION
    };
    let time = roles::Role {
        lh: copy.lh,
        ..roles::SMALL
    };
    let circle = el()
        .size(Space::X14, Space::X14)
        .radius(Radius::PILL)
        .border(1.4, p.faint)
        .a11y_hidden();
    let content = row()
        .w_full()
        .min_w(Space::X0)
        .h(Size::MEMORY_ROW)
        .px(Space::X10)
        .gap(Space::X10)
        .items_center()
        .child(circle)
        .children(subject.map(|name| copy.bold().line(name, p.ink).shrink()))
        .child(
            copy.line(
                question.replace('\n', " "),
                if subject.is_some() { p.soft } else { p.ink },
            )
            .grow(1.0)
            .min_w(Space::X0),
        )
        .children((!when.is_empty()).then(|| time.line(when, p.faint)));
    row_shell(
        content,
        format!("mprop-{}", pr.id),
        format!("Open the proposal: {claim}"),
        selected,
        at_cursor,
        pr.id.clone(),
        p,
    )
    .min_w(Space::X0)
    .on_key(move |s: &mut State, event, tx| {
        selected && event.key == Key::Enter && on_key(s, event, tx)
    })
}

fn candidate_row(
    s: &State,
    c: &sidenote::core::memory::MigrationCandidate,
    lay: Lay,
    p: Palette,
) -> El {
    let m = &s.memory;
    let id = &c.record.id;
    let selected = m.panel && m.cursor.as_deref() == Some(id.as_str());
    let at_cursor = m.keyboard && m.cursor.as_deref() == Some(id.as_str()) && !selected;
    let claim = plain(c.record.text.as_deref().unwrap_or_default());
    let mut tags = row().gap(6.0).items_center();
    if c.ambiguous {
        tags = tags.child(badge("May hold more than one claim", p.open, Some(p.chip)));
    }
    if c.uncited {
        tags = tags.child(badge("No citation", p.warn, Some(p.warnbg)));
    }
    let line_no = roles::META.wrap(format!("Line {}", c.line), p.faint);
    let content = if lay.compact {
        row().w_full().h(54.0).gap(10.0).items_center().child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(roles::SMALL.medium().line(&claim, p.ink))
                .child(row().gap(8.0).items_center().child(line_no).child(tags)),
        )
    } else {
        row()
            .w_full()
            .h(38.0)
            .gap(10.0)
            .items_center()
            .child(roles::SMALL.medium().line(&claim, p.ink).grow(1.0))
            .child(row().items_center().child(tags))
            .child(row().w(56.0).justify_end().child(line_no))
    };
    row_shell(
        content,
        format!("mcand-{id}"),
        format!("Open the candidate: {claim}"),
        selected,
        at_cursor,
        id.clone(),
        p,
    )
}

fn group_head(name: &str, n: usize, p: Palette) -> El {
    row()
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .child(roles::GROUP.wrap(name, p.ink))
        .child(roles::META.medium().wrap(n.to_string(), p.faint))
}

// ---- the top of the page -------------------------------------------------------------------

fn migration_banner(s: &State, narrow: bool, p: Palette) -> El {
    let m = &s.memory;
    let Some(v) = &m.preview else {
        return el();
    };
    let mut counts = row().flex_wrap().gaps(Space::X6, Space::X6).child(badge(
        format!("{} ready to import", v.imported),
        p.ink,
        Some(p.chip),
    ));
    if v.uncited > 0 {
        counts = counts.child(badge(
            format!("{} without a source", v.uncited),
            p.warn,
            Some(p.warnbg),
        ));
    }
    if v.ambiguous > 0 {
        counts = counts.child(badge(
            format!("{} may combine facts", v.ambiguous),
            p.open,
            Some(p.chip),
        ));
    }
    let skim = kit_button(
        if m.before == Before::Candidates {
            "Show original text"
        } else {
            "Preview items"
        },
        ButtonVariant::Neutral,
        p,
    )
    .key("mig-skim")
    .label("Switch between the original text and the items that would be imported")
    .on_press(|s: &mut State| {
        s.memory.before = if s.memory.before == Before::Candidates {
            Before::Text
        } else {
            Before::Candidates
        };
        s.close_record();
    });
    let accept = kit_button(
        if m.preview_running {
            "Preparing preview..."
        } else {
            "Upgrade memory"
        },
        ButtonVariant::Primary,
        p,
    )
    .key("mig-accept")
    .label("Accept the migration")
    .on_press(|s: &mut State| s.migration_accept());
    let mut card = cards::panel(p)
        .key("mem-banner")
        .gap(Space::X10)
        .px(if narrow { Space::X12 } else { Space::X16 })
        .py(Space::X14)
        .child(roles::TITLE.wrap("Upgrade your saved memory", p.ink))
        .child(roles::META.wrap("Move your notes into individual items you can review, edit, or retire one by one. Nothing changes until you upgrade, and your original text stays backed up in company.legacy.md.", p.soft))
        .child(counts)
        .child(
            row()
                .flex_wrap()
                .gaps(Space::X8, Space::X8)
                .items_center()
                .child(accept)
                .child(skim)
                .child(
                    kit_button("Refresh preview", ButtonVariant::Ghost, p)
                        .key("mig-rerun")
                        .on_press(|s: &mut State| s.migration_prepare(true)),
                ),
        );
    if m.preview_running {
        card = card.child(roles::META.wrap(
            "Organizing items in the background. You can keep using SideNote.",
            p.soft,
        ));
    }
    for (title, issues) in [
        ("Unplaced text", &v.unplaced),
        ("Kept the original paragraph", &v.fallbacks),
    ] {
        for issue in issues {
            card = card.child(roles::META.wrap(
                format!(
                    "{title}, line {}: {}\n{}",
                    issue.line, issue.reason, issue.text
                ),
                p.warn,
            ));
        }
    }
    if let Some(e) = m.errors.get("migration") {
        card = card.child(
            error_state("Memory migration failed", e, None, p).key("memory-migration-error"),
        );
    }
    card
}

fn search_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.key == Key::Escape {
        s.memory.search = TextEdit::default();
        tx.blur();
        return true;
    }
    matches!(e.key, Key::Down | Key::Up) && e.mods == rune::Mods::default() && on_key(s, e, tx)
}

fn state_message(message: El, key: &str) -> El {
    // Replace status copy together so an old message cannot contradict the new state.
    message.key(key).transition(Transition::none())
}

fn memory_empty(title: &str, body: &str, p: Palette) -> El {
    state_message(empty_state(title, body, None, p), "memory-empty")
}

fn memory_guide(p: Palette) -> El {
    let steps = [
        (
            "Captured from your meetings",
            "SideNote notices people, projects, decisions, commitments, and open questions as you meet.",
        ),
        (
            "You stay in control",
            "New suggestions wait in To close so you can approve, edit, or dismiss them before anything is saved.",
        ),
        (
            "Used when you ask",
            "Saved memories give SideNote context across your notes and answers.",
        ),
    ];
    let mut panel = cards::panel(p).key("memory-guide");
    for (i, (title, body)) in steps.into_iter().enumerate() {
        if i > 0 {
            panel = panel.child(hairline(p));
        }
        panel = panel.child(
            col()
                .w_full()
                .px(Space::X16)
                .py(Space::X12)
                .gap(Space::X2)
                .child(roles::NAME.wrap(title, p.ink))
                .child(roles::META.wrap(body, p.soft)),
        );
    }
    panel
}

fn record_list(s: &State, width: f32, p: Palette) -> El {
    let m = &s.memory;
    let recs = m.sorted_records();
    if recs.is_empty() {
        if !m.can_show_empty() {
            return el();
        }
        if m.search.text.trim().is_empty()
            && m.records.is_empty()
            && m.proposals.is_empty()
            && matches!(m.tab, Tab::All | Tab::Accepted)
        {
            return col()
                .w_full()
                .gap(Space::X14)
                .child(memory_empty(
                    "No memories saved yet",
                    "SideNote builds memory from your meetings and asks before saving anything new.",
                    p,
                ))
                .child(memory_guide(p));
        }
        let (head, body) = if !m.search.text.trim().is_empty() {
            (
                "No saved memories match",
                "Try a different search, or press Enter to ask SideNote.",
            )
        } else if m.records.is_empty() {
            (
                "No saved memories yet",
                "Approve suggestions in To close to build your saved memory.",
            )
        } else if m.tab == Tab::All && m.scope == Scope::NeedsReview {
            (
                "Nothing to re-confirm",
                "Every saved memory was confirmed in the last 90 days.",
            )
        } else {
            (
                "Nothing matches these filters",
                "Clear a filter, switch tabs, or try a different search.",
            )
        };
        return memory_empty(head, body, p);
    }
    let mut out = col().w_full();
    if m.tab == Tab::Accepted {
        for group in KEPT_GROUPS {
            let of: Vec<&&MemoryRecord> = recs
                .iter()
                .filter(|r| kept_group(r.record_type) == group)
                .collect();
            if of.is_empty() {
                continue;
            }
            let collapsed = m.kept_collapsed.contains(&group);
            let chevron = if collapsed {
                &icons::CHEVRON_RIGHT
            } else {
                &icons::CHEVRON_DOWN
            };
            let label = kept_group_label(group);
            let header = pressable(
                row()
                    .w_full()
                    .h(Size::MEMORY_KEPT_ROW)
                    .gap(Space::X10)
                    .items_center()
                    .child(icons::draw(chevron, Space::X12, p.soft))
                    .child(roles::CAPTION.wrap(label, p.ink))
                    .child(KEPT_META.wrap(of.len().to_string(), p.faint)),
            )
            .key(format!("memory-collapse-{group:?}"))
            .label(format!(
                "{} {}, {}",
                if collapsed { "Expand" } else { "Collapse" },
                label,
                of.len()
            ))
            .w_full()
            .radius(corner(Radius::ROW))
            .hover(p.chip)
            .expanded(!collapsed)
            .on_press(move |s: &mut State| {
                if s.memory.kept_collapsed.contains(&group) {
                    s.memory.kept_collapsed.retain(|value| *value != group);
                } else {
                    s.memory.kept_collapsed.push(group);
                }
            });
            let mut g = col().w_full().mt(Space::X10).child(header);
            if collapsed {
                out = out.child(g);
                continue;
            }
            let mut rows = col().w_full().key(format!("memory-group-{group:?}"));
            for r in of {
                rows = rows.child(super::ask::keep_caret(
                    s,
                    record_row(m, r, width, s.edit_busy, p),
                ));
            }
            g = g.child(rows);
            out = out.child(g);
        }
        return out;
    }
    for kind in KINDS {
        let of: Vec<&&MemoryRecord> = recs.iter().filter(|r| r.record_type == kind).collect();
        if of.is_empty() {
            continue;
        }
        let collapsed = m.collapsed.contains(&kind);
        let chevron = if collapsed {
            &icons::CHEVRON_RIGHT
        } else {
            &icons::CHEVRON_DOWN
        };
        let header = pressable(
            row()
                .w_full()
                .min_h(Size::CONTROL)
                .px(Space::X8)
                .gap(Space::X6)
                .items_center()
                .child(icons::draw(chevron, icons::INLINE, p.soft))
                .child(roles::GROUP.wrap(kind_label(kind), p.ink))
                .child(roles::META.medium().wrap(of.len().to_string(), p.faint)),
        )
        .key(format!("memory-collapse-{kind:?}"))
        .label(format!(
            "{} {}, {}",
            if collapsed { "Expand" } else { "Collapse" },
            kind_label(kind),
            of.len()
        ))
        .w_full()
        .radius(corner(Radius::ROW))
        .hover(p.chip)
        .expanded(!collapsed)
        .on_press(move |s: &mut State| {
            if s.memory.collapsed.contains(&kind) {
                s.memory.collapsed.retain(|value| *value != kind);
            } else {
                s.memory.collapsed.push(kind);
            }
        });
        let mut g = col()
            .w_full()
            .mt(roles::GROUP_TOP)
            .gap(Space::X4)
            .child(header);
        if collapsed {
            out = out.child(g);
            continue;
        }
        let mut rows = col().w_full().key(format!("memory-group-{kind:?}"));
        for (index, r) in of.into_iter().enumerate() {
            if index > 0 {
                rows = rows.child(rows::Density::Rail.separator(width, p));
            }
            rows = rows.child(super::ask::keep_caret(
                s,
                record_row(m, r, width, s.edit_busy, p),
            ));
        }
        g = g.child(rows);
        out = out.child(g);
    }
    out
}

fn proposal_list(s: &State, p: Palette) -> El {
    let m = &s.memory;
    let proposals: Vec<_> = layout::proposals(m, m.kind).collect();
    if proposals.is_empty() {
        if !layout::pending_only(m.tab) || !m.can_show_empty() {
            return el();
        }
        if m.proposals
            .iter()
            .any(|pp| m.tab == Tab::Review || proposal_tab(pp) == m.tab)
        {
            return memory_empty(
                "No suggestions match these filters",
                "Clear a filter to see other suggestions waiting for review.",
                p,
            );
        }
        if m.tab == Tab::Conflicts {
            return memory_empty(
                "No conflicts",
                "Everything SideNote extracted agrees with your saved memory.",
                p,
            );
        }
        return memory_empty(
            "All caught up",
            "When SideNote spots new facts, decisions, or commitments in your meetings, they wait here for your approval.",
            p,
        );
    }
    let mut g = col().w_full().mt(Space::X6);
    if m.tab == Tab::Review && m.panel && !split_geometry(s, true).2 {
        g = g.max_w(560.0);
    }
    for pp in proposals {
        g = g.child(super::ask::keep_caret(s, proposal_row(s, pp, p)));
    }
    if m.set_aside > 0
        && m.migrated
        && m.tab == Tab::Review
        && m.layout() == layout::EffectiveLayout::List
        && m.kind.is_none()
        && m.project.is_none()
        && m.person.is_none()
        && m.meeting.is_none()
        && m.refresh_error.is_none()
        && m.search_query().is_empty()
    {
        g = g.child(
            roles::META
                .wrap(format!("{} set aside", m.set_aside), p.faint)
                .key("memory-set-aside")
                .mt(Space::X12),
        );
    }
    g
}

fn candidate_list(s: &State, lay: Lay, p: Palette) -> El {
    let m = &s.memory;
    let candidates = m
        .preview
        .as_ref()
        .map_or(&[][..], |v| v.candidates.as_slice());
    if candidates.is_empty() {
        if !m.can_show_empty() {
            return el();
        }
        if m.preview_running {
            let loading = loading_state("Preparing migration preview...", s, p).role("status");
            return state_message(loading, "memory-preview-loading");
        }
        if m.preview.is_none() {
            let hint = roles::SMALL.wrap("Reopen Memory to load the migration preview.", p.soft);
            return state_message(hint, "memory-preview-unavailable");
        }
        return memory_empty(
            "No claims to import",
            "The preview found no claims it can import from the old memory.",
            p,
        );
    }
    let mut out = col().w_full();
    let mut groups: Vec<(String, Vec<&sidenote::core::memory::MigrationCandidate>)> = Vec::new();
    for c in candidates {
        let name = c.record.project.clone().unwrap_or_else(|| "Company".into());
        match groups.iter_mut().find(|(n, _)| *n == name) {
            Some((_, v)) => v.push(c),
            None => groups.push((name, vec![c])),
        }
    }
    for (name, of) in groups {
        let mut g = col()
            .w_full()
            .mt(roles::GROUP_TOP)
            .gap(1.0)
            .child(group_head(&name, of.len(), p));
        for c in of {
            g = g.child(super::ask::keep_caret(s, candidate_row(s, c, lay, p)));
        }
        out = out.child(g);
    }
    out
}

fn list_column(
    s: &State,
    k: &Kit,
    p: Palette,
    narrow: bool,
    list_w: f32,
    layer: &mut Vec<El>,
) -> El {
    let m = &s.memory;
    if m.settle_all {
        return settled::all(s, p, narrow);
    }
    // Before layout is available, use the cap and gutters of the rail-free page shell.
    let page_width = rune::memo::layout_with("memory-top", |rect| rect[2])
        .unwrap_or((list_w - 2.0 * 16.0).clamp(0.0, COLUMN));
    let view_width = if s.app_w.get() > 0.0 {
        s.app_w.get()
    } else {
        list_w
    };
    let lay = Lay {
        compact: narrow || view_width < 700.0,
    };
    let meta = m.meeting.as_ref().map(|id| {
        let title = deck::note_title_in(&s.meetings, id);
        let from = if id.is_empty() {
            title
        } else {
            format!("From {title}")
        };
        roles::META
            .wrap(from, p.soft)
            .wrap_anywhere()
            .key("memory-meeting")
    });
    let counts = layout::filter_counts(m);
    let subtitle = meta.or_else(|| {
        (m.snapshot_loaded || !m.records.is_empty() || !m.proposals.is_empty())
            .then(|| landing::count(s, p, &counts))
    });
    let mut doc = col()
        .key("memory-top")
        .pt(Space::X20 + Space::X2)
        .pb(super::ask::FADE_CLEAR);
    if !m.migrated {
        doc = doc.child(screen_header(
            text("Memory").key("memory-title"),
            subtitle,
            Vec::new(),
            p,
        ));
        doc = doc
            .child(landing::search(s, k, p).w_full().mb(14.0))
            .child(migration_banner(s, narrow, p).mb(14.0));
        match m.before {
            Before::Text => {
                doc = doc.child(legacy_text(s, k, p));
            }
            Before::Candidates => {
                doc = doc.child(candidate_list(s, lay, p));
            }
        }
        doc = doc.child(landing::migration_proposals(s, k, p));
    } else {
        let title_text = || {
            text("Memory")
                .key("memory-title")
                .font(display(PAGE_TITLE).lh(32.0))
                .color(p.ink)
                .wrap()
        };
        let head = if narrow {
            col()
                .w_full()
                .gap(Space::X12)
                .child(
                    col()
                        .key("screen-header")
                        .w_full()
                        .child(title_text())
                        .children(subtitle.map(|meta| meta.mt(Space::X4))),
                )
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap(Space::X8)
                        .items_center()
                        .child(layout::layout_control(s, k, p, layer))
                        .child(landing::search(s, k, p).grow(1.0).min_w(Size::SEARCH_W)),
                )
        } else {
            row()
                .w_full()
                .flex_wrap()
                .gap(Space::X12)
                .items_center()
                .child(
                    col()
                        .key("screen-header")
                        .grow(1.0)
                        .min_w(Size::SEARCH_W)
                        .child(title_text())
                        .children(subtitle.map(|meta| meta.mt(Space::X4))),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(Space::X8)
                        .items_center()
                        .child(layout::layout_control(s, k, p, layer))
                        .child(landing::search(s, k, p).w(Size::SEARCH_W)),
                )
        };
        doc = doc.child(head.key("memory-head")).child(
            layout::toolbar(s, p, &counts)
                .key("memory-toolbar")
                .mt(Space::X14)
                .mb(Space::X6),
        );
        let body = match m.layout() {
            layout::EffectiveLayout::Ledger => ledger::body(s, page_width, p),
            layout::EffectiveLayout::Deck => {
                if layout::pending_only(m.tab) {
                    deck::body(s, page_width, p)
                } else {
                    col()
                        .w_full()
                        .max_w(COLUMN)
                        .child(proposal_list(s, p))
                        .child(record_list(s, page_width.min(COLUMN), p))
                }
            }
            layout::EffectiveLayout::Matrix => matrix::body(s, page_width, p),
            layout::EffectiveLayout::List => {
                let list = col().w_full();
                let list = if m.tab == Tab::Review {
                    list.items_start()
                } else {
                    list
                };
                let mut list = list.child(proposal_list(s, p).key("memory-proposals-section"));
                if !layout::pending_only(m.tab) {
                    list = list.child(
                        col()
                            .key("memory-records-section")
                            .w_full()
                            .child(record_list(s, page_width, p)),
                    );
                    let forgotten = m
                        .records
                        .iter()
                        .filter(|r| r.status == RecordStatus::Forgotten)
                        .count();
                    if forgotten > 0 {
                        list = list.child(
                            roles::META
                                .wrap(
                                    format!(
                                        "{} forgotten. Their text is gone from memory, and the same sources will not recreate them.",
                                        plural(forgotten, "claim is", "claims are")
                                    ),
                                    p.faint,
                                )
                                .key("memory-forgotten-note")
                                .mt(Space::X16),
                        );
                    }
                }
                list
            }
        };
        doc = doc.child(col().key("memory-body").w_full().child(body));
    }
    if m.tab == Tab::All
        && m.search.text.trim().is_empty()
        && (!m.migrated || m.layout() == layout::EffectiveLayout::List)
    {
        let history = landing::history(s, p).key("memory-history");
        doc = doc.child(history);
    }
    let shell = if m.migrated {
        wide_page_shell(narrow, doc, p)
    } else {
        page_shell(doc, None, p)
    };
    let viewport = super::widgets::scroll(shell, "memory-scroll");
    let pane = col().key("memory-landing");
    pane.grow(1.0).min_w(0.0).min_h(0.0).child(viewport)
}

fn legacy_text(s: &State, k: &Kit, p: Palette) -> El {
    let m = &s.memory;
    let mut c = col()
        .key("mem-legacy")
        .w_full()
        .gap(6.0)
        .child(spaced_caps("Current memory text", p));
    if m.legacy.trim().is_empty() {
        if !m.can_show_empty() || m.preview.is_none() {
            return el();
        }
        return c.child(roles::SMALL.wrap(
            "There is no company memory yet. New memory needs owner approval.",
            p.soft,
        ));
    }
    c = c.child(prose(s, k, p, &m.legacy, "mem-legacy", 15.0));
    c
}

// ---- the panel -----------------------------------------------------------------------------

/// The row for a picture step an annotation memory came from, or `None` for any other source.
fn annotation_source_row(s: &State, src: &MemorySource, key: &str, p: Palette) -> Option<El> {
    let reference = src.annotation_ref()?;
    let title = s
        .annotation_capture_title(&reference.capture_id)
        .unwrap_or("Annotation note")
        .to_string();
    let label = row().gap(6.0).items_center().child(
        text(title.clone())
            .font(roles::CONTROL.style())
            .color(p.ink)
            .truncate()
            .min_w(0.0)
            .shrink(),
    );
    if !s.config.features.annotations {
        return Some(label.w_full());
    }
    Some(
        pressable(label)
            .key(format!("{key}-annotation"))
            .label(format!("Open the annotation note: {title}"))
            .help("Open the note at this step")
            .w_full()
            .on_press(move |s: &mut State, _tx: &mut Tx| s.open_annotation_step(reference.clone())),
    )
}

fn kb_source_row(
    s: &State,
    src: &MemorySource,
    path: &str,
    revision: Option<&str>,
    key: String,
    p: Palette,
) -> El {
    annotation_source_row(s, src, &key, p).unwrap_or_else(|| {
        let revision = match revision {
            Some(r) => format!("KB revision {}", r.chars().take(7).collect::<String>()),
            None => "KB revision not recorded".to_string(),
        };
        col()
            .w_full()
            .gap(Space::X0)
            .child(copy_row(s, path, format!("{key}-kb"), p))
            .child(roles::META.wrap(revision, p.faint))
    })
}

/// A source row's hover fill reaches past its text, so each row shifts left to line up its text.
fn source_block(s: &State, sources: &[MemorySource], key: &str, p: Palette) -> El {
    let mut c = col()
        .w_full()
        .gap(2.0)
        .child(spaced_caps("Sources", p).mb(2.0));
    if sources.is_empty() {
        c = c.child(roles::META.wrap("No source recorded.", p.faint));
    }
    let rows = source_rows(
        s,
        sources.iter().filter_map(|src| match src {
            MemorySource::Meeting { reference } => Some(reference.as_str()),
            MemorySource::Kb { .. } => None,
        }),
        &format!("{key}-src"),
        p,
    );
    c = c.children(rows.into_iter().map(|row| row.mx(-Space::X4)));
    for (n, src) in sources.iter().enumerate() {
        match src {
            MemorySource::Meeting { .. } => {}
            MemorySource::Kb { path, revision } => {
                c = c.child(kb_source_row(
                    s,
                    src,
                    path,
                    revision.as_deref(),
                    format!("{key}-{n}"),
                    p,
                ));
            }
        }
    }
    c.child(
        roles::META
            .wrap(
                "A source shows where a claim came from. It does not prove the claim.",
                p.faint,
            )
            .mt(4.0),
    )
}

fn event_name(op: &str) -> String {
    match op {
        "accept_migration" => "Imported from the old memory text".into(),
        "accept_proposal" => "Accepted a proposal from the daily check".into(),
        "reject_proposal" => "Rejected a proposal".into(),
        "edit" => "Edited by you".into(),
        "confirm" => "Confirmed by you".into(),
        "retire" => "Retired by you".into(),
        "forget" => "Forgotten".into(),
        other => {
            let mut t = other.replace('_', " ");
            if let Some(f) = t.get(..1) {
                t = format!("{}{}", f.to_uppercase(), &t[1..]);
            }
            t
        }
    }
}

fn history_block(s: &State, r: &MemoryRecord, p: Palette) -> El {
    let m = &s.memory;
    let mut c = col()
        .w_full()
        .gap(3.0)
        .child(spaced_caps("History", p).mb(2.0));
    let mut lines: Vec<(String, String)> = m
        .history
        .iter()
        .filter(|e| {
            e.record_id == r.id || (e.record_id == "migration" && r.id.starts_with("legacy-"))
        })
        .map(|e| {
            let mut label = event_name(&e.operation);
            if let Some(text) = e.decision.as_ref().and_then(|d| d.text.as_deref()) {
                label.push('\n');
                label.push_str(text);
            }
            if let Some(comment_label) = e.comment_label {
                label.push('\n');
                label.push_str(comment_label);
            }
            (day_text(&e.at), label)
        })
        .collect();
    if let Some(prev) = r.supersedes.as_ref().and_then(|id| m.record(id)) {
        lines.push((
            day_text(&prev.updated_at),
            format!(
                "Replaces: {}",
                plain(prev.text.as_deref().unwrap_or("an earlier claim"))
            ),
        ));
    }
    if let Some(next) = m
        .records
        .iter()
        .find(|x| x.supersedes.as_deref() == Some(r.id.as_str()))
    {
        lines.push((
            day_text(&next.updated_at),
            format!(
                "Replaced by: {}",
                plain(next.text.as_deref().unwrap_or_default())
            ),
        ));
    }
    if lines.is_empty() {
        c = c.child(roles::META.wrap("No changes recorded since it was added.", p.faint));
    }
    for (when, what) in lines.into_iter().rev() {
        c = c.child(
            row()
                .w_full()
                .gap(10.0)
                .items_start()
                .child(roles::META.medium().wrap(when, p.faint).w(78.0))
                .child(roles::META.wrap(what, p.soft).grow(1.0).min_w(0.0)),
        );
    }
    c
}

fn short_day(at: &str) -> Option<String> {
    parse_day(at).map(|d| d.format("%-d %b").to_string())
}

fn kept_decided_line(m: &MemState, r: &MemoryRecord) -> Option<String> {
    let when_phrase = |at: &str| {
        if parse_day(at) == Some(m.today) {
            "today".to_string()
        } else {
            format!("on {}", day_text(at))
        }
    };
    let latest_owner_event = m.history.iter().rev().find(|e| {
        e.record_id == r.id
            && !e.undone
            && matches!(
                e.operation.as_str(),
                "accept_proposal" | "confirm" | "edit" | "accept_migration"
            )
    });
    if let Some(e) = latest_owner_event {
        let when = when_phrase(&e.at);
        return match e.operation.as_str() {
            "accept_proposal" => Some(format!("You decided this {when}.")),
            "confirm" => Some(format!("You confirmed this {when}.")),
            "edit" => Some(format!("You edited this {when}.")),
            "accept_migration" => Some(format!("Imported from memory {when}.")),
            _ => None,
        };
    }
    if r.basis == Basis::OwnerConfirmed {
        return Some(match r.last_confirmed.as_deref() {
            Some(at) => format!("You confirmed this {}.", when_phrase(at)),
            None => "You confirmed this.".into(),
        });
    }
    if let Some(at) = r.last_confirmed.as_deref() {
        return Some(format!("Confirmed {}.", when_phrase(at)));
    }
    r.first_seen
        .as_deref()
        .map(|at| format!("First seen {}.", when_phrase(at)))
}

fn kept_source_block(s: &State, sources: &[MemorySource], key: &str, p: Palette) -> El {
    let mut c = col()
        .key("mem-kept-sources")
        .w_full()
        .gap(Space::X4)
        .child(spaced_caps("Where it came from", p).mb(Space::X2));
    if sources.is_empty() {
        return c.child(roles::META.wrap("No source recorded.", p.faint));
    }
    let mut seen_meetings = Vec::new();
    for (i, src) in sources.iter().enumerate() {
        match src {
            MemorySource::Meeting { reference } => {
                let Some((id, stamp)) = deck::meeting_parts(reference) else {
                    continue;
                };
                if seen_meetings.contains(&id) {
                    continue;
                }
                seen_meetings.push(id);
                let row_key = format!("{key}-src-{i}");
                let Some(meeting) = s.meetings.iter().find(|m| m.id == id) else {
                    c = c.child(
                        roles::META
                            .wrap(format!("Meeting {id} is not in the list"), p.faint)
                            .key(row_key),
                    );
                    continue;
                };
                let title = meeting.title.clone();
                let date = meeting
                    .started
                    .map(|started| started.format("%-d %b").to_string())
                    .unwrap_or_default();
                let target = match stamp {
                    Some(at) => format!("{id}@{at}"),
                    None => id.to_string(),
                };
                let origin = row_key.clone();
                let line = row()
                    .w_full()
                    .min_w(Space::X0)
                    .min_h(Size::CONTROL)
                    .px(Space::X4)
                    .gap(Space::X8)
                    .items_center()
                    .radius(corner(Radius::ROW))
                    .child(icons::draw(&icons::DIARY, icons::INLINE, p.faint))
                    .child(roles::SMALL.line(&title, p.ink).grow(1.0).min_w(Space::X0))
                    .children((!date.is_empty()).then(|| roles::META.line(date, p.faint)));
                c = c.child(
                    pressable(line)
                        .key(row_key)
                        .label(format!("Open {title}"))
                        .w_full()
                        .radius(corner(Radius::ROW))
                        .hover(p.sel)
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            s.open_check_citation(&target, origin.clone(), tx)
                        }),
                );
            }
            MemorySource::Kb { path, revision } => {
                c = c.child(kb_source_row(
                    s,
                    src,
                    path,
                    revision.as_deref(),
                    format!("{key}-{i}"),
                    p,
                ));
            }
        }
    }
    c
}

fn kept_used_in_block(s: &State, r: &MemoryRecord, p: Palette) -> Option<El> {
    let project = r
        .project
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())?;
    let line = row()
        .w_full()
        .min_w(Space::X0)
        .min_h(Size::CONTROL)
        .px(Space::X4)
        .gap(Space::X8)
        .items_center()
        .radius(corner(Radius::ROW))
        .child(icons::draw(&icons::FOLDER, icons::INLINE, p.faint))
        .child(roles::SMALL.line(project, p.ink).grow(1.0).min_w(Space::X0));
    let item = if s.config.features.projects {
        let project_id = s
            .areas
            .catalog
            .project(&s.tasks.projects, project)
            .map_or_else(
                || sidenote::core::areas::project_id(project),
                |found| found.id.clone(),
            );
        pressable(line)
            .key("mem-kept-used-project")
            .label(format!("Open project {project}"))
            .w_full()
            .radius(corner(Radius::ROW))
            .hover(p.sel)
            .on_press(move |s: &mut State| s.open_project_detail(Some(project_id.clone())))
    } else {
        line.key("mem-kept-used-project")
    };
    Some(
        col()
            .key("mem-kept-used-in")
            .w_full()
            .gap(Space::X4)
            .child(spaced_caps("Used in", p).mb(Space::X2))
            .child(item),
    )
}

fn kept_before_block(m: &MemState, r: &MemoryRecord, p: Palette) -> Option<El> {
    let prev_id = r.supersedes.as_deref()?;
    let (label, date) = match m.records.iter().find(|x| x.id == prev_id) {
        Some(prev) if prev.status == RecordStatus::Forgotten => (
            "Earlier item was forgotten.".to_string(),
            short_day(&prev.updated_at),
        ),
        Some(prev) => {
            let text_ = prev
                .text
                .as_deref()
                .map(plain)
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Earlier item has no text recorded.".to_string());
            (text_, short_day(&prev.updated_at))
        }
        None => ("Earlier item is no longer available.".to_string(), None),
    };
    Some(
        col()
            .key("mem-kept-before")
            .w_full()
            .gap(Space::X4)
            .child(spaced_caps("Before", p).mb(Space::X2))
            .child(
                row()
                    .w_full()
                    .min_w(Space::X0)
                    .gap(Space::X8)
                    .items_start()
                    .child(roles::SMALL.wrap(label, p.soft).grow(1.0).min_w(Space::X0))
                    .children(date.map(|d| roles::META.line(d, p.faint))),
            ),
    )
}

fn kept_history_disclosure(s: &State, r: &MemoryRecord, p: Palette) -> El {
    let open = s.memory.history_open;
    let chevron = if open {
        &icons::CHEVRON_DOWN
    } else {
        &icons::CHEVRON_RIGHT
    };
    let toggle = pressable(
        row()
            .w_full()
            .min_h(Size::CONTROL)
            .gap(Space::X6)
            .items_center()
            .child(icons::draw(chevron, icons::INLINE, p.soft))
            .child(spaced_caps("History", p)),
    )
    .key("mem-history-toggle")
    .label(if open { "Hide history" } else { "Show history" })
    .w_full()
    .radius(corner(Radius::ROW))
    .hover(p.sel)
    .expanded(open)
    .on_press(|s: &mut State| s.memory.history_open = !s.memory.history_open);
    col()
        .w_full()
        .gap(Space::X6)
        .child(toggle)
        .children(open.then(|| history_block(s, r, p)))
}

fn edit_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.key == Key::Escape {
        s.close_record();
        tx.blur();
        return true;
    }
    false
}

fn record_panel(s: &State, k: &Kit, r: &MemoryRecord, overlay: bool, p: Palette) -> El {
    let m = &s.memory;
    let id = r.id.clone();
    let text_ = r.text.clone().unwrap_or_default();
    let review = needs_review(r, m.today);
    let mut body = col()
        .w_full()
        .gap(Space::X16)
        .px(Space::X20)
        .pt(Space::X4)
        .pb(if overlay {
            super::ask::FADE_CLEAR
        } else {
            Space::X20 + Space::X4
        });
    if m.tab != Tab::Accepted {
        body = body.child(
            row()
                .flex_wrap()
                .gaps(Space::X6, Space::X6)
                .items_center()
                .child(badge(kind_one(r.record_type), p.soft, Some(p.chip)))
                .child(status_badge(r.status, p)),
        );
    }
    if m.editing {
        body = body.child(
            TextArea::new(&m.edit)
                .label("Memory text")
                .auto_grow(5, 14)
                .on_edit(|s: &mut State| &mut s.memory.edit)
                .read_only(s.updates.applying)
                .on_key(edit_key)
                .build(k)
                .key("mem-edit")
                .radius(corner(Radius::ROW))
                .fill(p.bg)
                .border(
                    Elevation::RING_SPREAD,
                    if m.edit.focused {
                        p.accent
                    } else {
                        p.field_line
                    },
                )
                .min_w(Space::X0),
        );
    } else {
        body = body.child(prose(s, k, p, &text_, &format!("mrow-{}", r.id), 15.0));
    }
    if m.tab == Tab::Accepted {
        if let Some(decided) = kept_decided_line(m, r) {
            body = body.child(roles::SMALL.wrap(decided, p.soft).key("mem-kept-decided"));
        }
        body = body
            .child(kept_source_block(s, &r.sources, &format!("mp-{}", r.id), p))
            .children(kept_used_in_block(s, r, p))
            .children(kept_before_block(m, r, p))
            .child(hairline(p))
            .child(kept_history_disclosure(s, r, p));
    } else {
        let mut props = col().w_full().gap(6.0);
        if let Some(pr) = &r.project {
            props = props.child(prop_row(
                "Project",
                row()
                    .gap(8.0)
                    .items_center()
                    .min_h(24.0)
                    .child(dot(7.0, p.soft))
                    .child(roles::CONTROL.wrap(pr, p.ink)),
                p,
            ));
        }
        if !r.people.is_empty() {
            props = props.child(prop_row(
                "People",
                roles::SMALL.wrap(r.people.join(", "), p.ink).mt(2.0),
                p,
            ));
        }
        props = props
            .child(prop_row(
                "Basis",
                roles::SMALL.wrap(basis_name(r.basis), p.ink).mt(2.0),
                p,
            ))
            .child(prop_row(
                "First seen",
                roles::META
                    .wrap(
                        r.first_seen
                            .as_deref()
                            .map_or_else(|| "Not recorded".to_string(), day_text),
                        if r.first_seen.is_some() {
                            p.ink
                        } else {
                            p.faint
                        },
                    )
                    .mt(2.0),
                p,
            ))
            .child(prop_row(
                "Confirmed",
                if review { roles::NAME } else { roles::SMALL }
                    .wrap(
                        r.last_confirmed
                            .as_deref()
                            .map_or_else(|| "Not confirmed yet".to_string(), day_text),
                        if review { p.open } else { p.ink },
                    )
                    .mt(2.0),
                p,
            ));
        body = body.child(props);
        if review && r.status == RecordStatus::Active {
            body = body.child(roles::META.wrap("Suggested for review: it has not been confirmed in the last 90 days. Age does not make a claim wrong.", p.soft));
        }
        body = body
            .child(hairline(p))
            .child(source_block(s, &r.sources, &format!("mp-{}", r.id), p))
            .child(hairline(p))
            .child(history_block(s, r, p));
    }
    if let Some(e) = m.errors.get(&r.id) {
        let retry_id = id.clone();
        body = body
            .child(roles::SMALL.medium().wrap(e, p.warn).role("alert"))
            .child(
                super::widgets::notice_action("Try again", p)
                    .key("mem-save-retry")
                    .self_start()
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.retry_record(&retry_id, tx)
                    }),
            );
    }

    let mut foot = col().w_full().px(Space::X16).py(Space::X12).gap(Space::X8);
    match m.ask {
        Some(Ask::Forget) => {
            let kk = id.clone();
            foot = foot
                .child(roles::SMALL.bold().wrap("Forget this memory?", p.ink))
                .child(roles::META.wrap("Its text is removed from memory, and the same sources will not bring it back. Old daily check reports, the legacy backup and your meetings may still contain it.", p.soft))
                .child(
                    row()
                        .gap(Space::X8)
                        .items_center()
                        .child(
                            kit_button("Forget it", ButtonVariant::Danger, p)
                                .key("mem-forget-go")
                                .on_press(move |s: &mut State| s.memory_forget(&kk)),
                        )
                        .child(
                            kit_button("Cancel", ButtonVariant::Neutral, p)
                                .key("mem-ask-cancel")
                                .on_press(|s: &mut State| s.memory.ask = None),
                        ),
                );
        }
        Some(Ask::Retire) => {
            let kk = id.clone();
            foot = foot
                .child(roles::SMALL.bold().wrap("Retire this memory?", p.ink))
                .child(roles::META.wrap("It leaves your active memory and stops informing future answers. Its text stays here as history under Retired.", p.soft))
                .child(
                    row()
                        .gap(Space::X8)
                        .items_center()
                        .child(
                            kit_button("Retire", ButtonVariant::Primary, p)
                                .key("mem-retire-go")
                                .on_press(move |s: &mut State| s.memory_retire(&kk)),
                        )
                        .child(
                            kit_button("Cancel", ButtonVariant::Neutral, p)
                                .key("mem-ask-cancel")
                                .on_press(|s: &mut State| s.memory.ask = None),
                        ),
                );
        }
        None if m.editing => {
            foot = foot.child(
                row()
                    .gap(Space::X8)
                    .items_center()
                    .child(
                        kit_button("Save", ButtonVariant::Primary, p)
                            .key("mem-edit-save")
                            .on_press(|s: &mut State| s.memory_edit_save()),
                    )
                    .child(
                        kit_button("Cancel", ButtonVariant::Neutral, p)
                            .key("mem-edit-cancel")
                            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                                s.cancel_memory_edit();
                                tx.blur();
                            }),
                    )
                    .child(
                        roles::META
                            .wrap(
                                "Saving counts as your confirmation of the new wording.",
                                p.faint,
                            )
                            .grow(1.0)
                            .min_w(0.0),
                    ),
            );
        }
        None => {
            let mut buttons = row().w_full().gap(Space::X8).items_center().flex_wrap();
            if r.status == RecordStatus::Active {
                let b = id.clone();
                if m.tab == Tab::Accepted {
                    buttons = buttons.child(
                        kit_button("Edit", ButtonVariant::Neutral, p)
                            .key("mem-edit")
                            .on_press(move |s: &mut State| s.memory_edit_start(&b)),
                    );
                } else {
                    let a = id.clone();
                    let confirm_variant = if review {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Neutral
                    };
                    let edit_variant = if review {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Primary
                    };
                    buttons = buttons
                        .child(
                            kit_button("Confirm", confirm_variant, p)
                                .key("mem-confirm")
                                .label("Confirm that this is still true")
                                .on_press(move |s: &mut State| s.memory_confirm(&a)),
                        )
                        .child(
                            kit_button("Edit", edit_variant, p)
                                .key("mem-edit")
                                .on_press(move |s: &mut State| s.memory_edit_start(&b)),
                        )
                        .child(
                            kit_button("Retire", ButtonVariant::Neutral, p)
                                .key("mem-retire")
                                .on_press(|s: &mut State| s.memory.ask = Some(Ask::Retire)),
                        );
                }
            } else {
                buttons = buttons.child(roles::META.wrap(
                    format!("{}. Its text stays here as history.", status_name(r.status)),
                    p.soft,
                ));
            }
            buttons = buttons.child(el().grow(1.0)).child(
                kit_button("Forget", ButtonVariant::Danger, p)
                    .key("mem-forget")
                    .label("Forget this memory")
                    .on_press(|s: &mut State| s.memory.ask = Some(Ask::Forget)),
            );
            foot = foot.child(buttons);
        }
    }
    panel_frame(
        "memory-panel",
        panel_top_beside_ask(
            s,
            kind_one(r.record_type),
            "Memory",
            overlay,
            |s| s.close_record(),
            p,
        ),
        super::widgets::scroll(body, "memory-panel-scroll"),
        foot,
        p,
    )
}

fn before_after_block(before: Option<(&str, String)>, after: (&str, String), p: Palette) -> El {
    let mut c = col().w_full().gap(Space::X8);
    if let Some((name, text_)) = before {
        c = c.child(
            col()
                .w_full()
                .gap(Space::X4)
                .px(Space::X12)
                .py(Space::X10)
                .radius(corner(Radius::ROW))
                .fill(p.chip)
                .child(spaced_caps(name, p))
                .child(roles::SMALL.wrap(text_, p.soft).selectable(true)),
        );
    }
    c.child(
        col()
            .w_full()
            .gap(Space::X4)
            .px(Space::X12)
            .py(Space::X10)
            .radius(corner(Radius::ROW))
            .fill(p.okbg)
            .child(spaced_caps(after.0, p))
            .child(roles::CONTROL.wrap(after.1, p.ink).selectable(true)),
    )
}

fn unapplied_comment(pp: &PendingProposal) -> bool {
    pp.can_rewrite() && pp.comment.is_some() && pp.revision_text().is_none()
}

fn original_button(m: &MemState, pp: &PendingProposal, key: String, p: Palette) -> Option<El> {
    (pp.can_rewrite() && pp.comment.is_some()).then(|| {
        let shown = pp.clone();
        button("Accept original wording", key, false, p)
            .button_disabled(!m.migrated)
            .on_press(move |s: &mut State| s.proposal_accept(&shown, AcceptChoice::Original))
    })
}

fn proposal_comment(s: &State, pp: &PendingProposal, p: Palette) -> Option<El> {
    let comment = pp.comment.as_deref()?;
    let id = &pp.proposal.id;
    let mut copy = col().w_full().gap(4.0);
    if let Some(text) = pp.revision_text() {
        let open = s.memory.earlier_wording.as_deref() == Some(id);
        let id = id.clone();
        copy = copy
            .child(roles::NAME.wrap("New wording ready", p.ink))
            .child(roles::SMALL.wrap(text, p.ink).selectable(true))
            .child(roles::SMALL.wrap(format!("Your comment: {comment}"), p.soft))
            .child(
                row().child(
                    button(
                        if open {
                            "Hide earlier wording"
                        } else {
                            "Show earlier wording"
                        },
                        format!("memory-earlier-{id}"),
                        false,
                        p,
                    )
                    .on_press(move |s: &mut State| {
                        s.memory.earlier_wording = (!open).then(|| id.clone());
                    }),
                ),
            )
            .children(open.then(|| roles::SMALL.wrap(&pp.proposal.text, p.soft)));
    } else if pp.can_rewrite() {
        let working = s
            .memory
            .rewrites
            .get(id)
            .is_some_and(|w| !w.cancel.stopped() || w.next.is_some());
        let stop_id = id.clone();
        let retry_id = id.clone();
        let request = pp.revision_request();
        copy = copy
            .child(roles::SMALL.wrap(format!("Your comment: {comment}"), p.soft))
            .child(roles::NAME.wrap(
                if working {
                    "Rewriting"
                } else {
                    "Rewrite failed"
                },
                p.ink,
            ))
            .child(roles::SMALL.wrap(
                "Wait for new wording or accept the original wording.",
                p.soft,
            ))
            .child(if working {
                button("Stop", format!("memory-stop-{id}"), false, p)
                    .on_press(move |s: &mut State| s.cancel_rewrite(&stop_id))
            } else {
                button("Try again", format!("memory-retry-{id}"), false, p).on_press(
                    move |s: &mut State| {
                        if let Some(request) = request.clone() {
                            s.start_rewrite(&retry_id, request);
                        }
                    },
                )
            });
    } else {
        copy = copy.child(roles::SMALL.wrap(format!("Your note: {comment}"), p.soft));
    }
    Some(copy)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InboxAction {
    AcceptShown,
    AcceptOriginal,
    RejectCurrent,
}

fn has_original_choice(pp: &PendingProposal) -> bool {
    pp.can_rewrite() && pp.comment.is_some()
}

fn proposal_has_second_choice(pp: &PendingProposal, target: Option<&MemoryRecord>) -> bool {
    has_original_choice(pp) || (pp.proposal.op != ProposalOp::Add && target.is_some())
}

fn resolve_inbox_choice(m: &MemState, pp: &PendingProposal) -> (InboxAction, usize) {
    let target = pp.proposal.target_id.as_deref().and_then(|id| m.record(id));
    let has_second = proposal_has_second_choice(pp, target);
    let chosen = match &m.inbox_choice {
        Some((id, idx)) if has_second && id == &pp.proposal.id => (*idx).min(1),
        _ => 0,
    };
    let action = if chosen == 1 && has_original_choice(pp) {
        InboxAction::AcceptOriginal
    } else if chosen == 1 {
        InboxAction::RejectCurrent
    } else {
        InboxAction::AcceptShown
    };
    (action, chosen)
}

fn visible_panel_proposal(s: &State) -> Option<PendingProposal> {
    let m = &s.memory;
    if !m.migrated || !(layout::pending_only(m.tab) || m.tab == Tab::All) || !m.panel {
        return None;
    }
    let id = m.cursor.as_deref()?;
    if !m.shown_ids_in(&s.meetings).iter().any(|shown| shown == id) {
        return None;
    }
    m.proposals.iter().find(|pp| pp.proposal.id == id).cloned()
}

fn apply_inbox_choice(s: &mut State, pp: &PendingProposal) {
    let (action, _) = resolve_inbox_choice(&s.memory, pp);
    let can_run =
        s.memory.migrated && (action == InboxAction::AcceptOriginal || !unapplied_comment(pp));
    if !can_run {
        return;
    }
    match action {
        InboxAction::RejectCurrent => s.proposal_reject(&pp.proposal.id),
        InboxAction::AcceptOriginal => s.proposal_accept(pp, AcceptChoice::Original),
        InboxAction::AcceptShown => s.proposal_accept(pp, AcceptChoice::Shown),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ChoiceEvidence {
    quote: Option<String>,
    source_label: Option<String>,
    source_target: Option<String>,
}

fn choice_evidence(
    sources: &[MemorySource],
    meetings: &[sidenote::core::Meeting],
) -> ChoiceEvidence {
    let mut best: Option<ChoiceEvidence> = None;
    for source in sources {
        let MemorySource::Meeting { reference } = source else {
            continue;
        };
        let Some((id, stamp)) = deck::meeting_parts(reference) else {
            continue;
        };
        let Some(meeting) = meetings.iter().find(|m| m.id == id) else {
            continue;
        };
        let title = flat(&meeting.title);
        let date = meeting
            .started
            .map(|started| started.format("%-d %b").to_string());
        let source_label = if title.is_empty() {
            None
        } else {
            Some(match date {
                Some(d) => format!("{title}, {d}"),
                None => title,
            })
        };
        let source_target = source_label
            .as_ref()
            .map(|_| stamp.map_or_else(|| id.to_string(), |at| format!("{id}@{at}")));
        let quote = stamp.and_then(|at| {
            let line = meeting.lines.get(meeting.target(at)?)?;
            let text = line.text.trim();
            if text.is_empty() {
                return None;
            }
            let who = line.who.trim();
            Some(if who.is_empty() {
                format!("\u{201c}{text}\u{201d}")
            } else {
                format!("{who}: \u{201c}{text}\u{201d}")
            })
        });
        let candidate = ChoiceEvidence {
            quote,
            source_label,
            source_target,
        };
        if candidate.quote.is_some() {
            return candidate;
        }
        if best.is_none() && candidate.source_label.is_some() {
            best = Some(candidate);
        }
    }
    best.unwrap_or_default()
}

struct ChoiceCard<'a> {
    digit: &'a str,
    title: &'a str,
    detail: Option<&'a str>,
    evidence: ChoiceEvidence,
    effect: &'a str,
    selected: bool,
    target: (String, usize),
}

fn choice_card(spec: ChoiceCard<'_>, p: Palette) -> El {
    let border_w = if spec.selected {
        1.5
    } else {
        Elevation::RING_SPREAD
    };
    let border_col = if spec.selected { p.ink } else { p.line };
    let bg = if spec.selected {
        p.card
    } else {
        rune::Color::TRANSPARENT
    };
    let source_el = spec
        .evidence
        .source_label
        .zip(spec.evidence.source_target)
        .map(|(label, cite_target)| {
            let src_key = format!("prop-choice-{}-source", spec.digit);
            let on_key_target = cite_target.clone();
            let on_key_origin = src_key.clone();
            let a11y = format!("Open source meeting: {label}");
            pressable(
                roles::META
                    .line(label.as_str(), p.faint)
                    .min_w(Space::X0)
                    .shrink(),
            )
            .key(src_key.clone())
            .label(a11y)
            .hover(p.chip)
            .radius(corner(Radius::ROW))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.open_check_citation(&cite_target, src_key.clone(), tx);
            })
            .on_key(move |s: &mut State, event, tx| {
                if event.key == Key::Enter
                    && event.mods == rune::Mods::default()
                    && !tx.key_repeat()
                {
                    s.open_check_citation(&on_key_target, on_key_origin.clone(), tx);
                    true
                } else {
                    false
                }
            })
        });
    let card = col()
        .w_full()
        .px(Space::X14)
        .py(Space::X12)
        .gap(Space::X4)
        .radius(corner(Radius::CARD))
        .fill(bg)
        .border(border_w, border_col)
        .child(
            row()
                .w_full()
                .gap(Space::X8)
                .items_center()
                .child(super::widgets::keycap(spec.digit, p))
                .child(
                    roles::SMALL
                        .bold()
                        .wrap(spec.title, p.ink)
                        .grow(1.0)
                        .min_w(Space::X0),
                ),
        )
        .children(
            spec.detail
                .filter(|text| !text.trim().is_empty())
                .map(|text| roles::SMALL.wrap(text, p.body)),
        )
        .children(spec.evidence.quote.map(|quote| {
            roles::SMALL
                .wrap(quote, p.body)
                .key(format!("prop-choice-{}-quote", spec.digit))
        }))
        .children(source_el)
        .child(roles::META.wrap(spec.effect, p.soft).mt(Space::X4));
    let target = spec.target;
    let press_target = target.clone();
    pressable(card)
        .key(format!("prop-choice-{}", spec.digit))
        .label(format!("Choice {}: {}", spec.digit, spec.title))
        .hover(p.sel)
        .on_press(move |s: &mut State| s.memory.inbox_choice = Some(press_target.clone()))
        .on_key(move |s: &mut State, event, tx| {
            if event.key == Key::Enter && event.mods == rune::Mods::default() && !tx.key_repeat() {
                if s.memory.inbox_choice.as_ref() == Some(&target) {
                    if let Some(pp) = visible_panel_proposal(s) {
                        apply_inbox_choice(s, &pp);
                    }
                } else {
                    s.memory.inbox_choice = Some(target.clone());
                }
                true
            } else {
                false
            }
        })
}

fn proposal_panel(s: &State, k: &Kit, pp: &PendingProposal, overlay: bool, p: Palette) -> El {
    let m = &s.memory;
    let pr = &pp.proposal;
    let target = pr.target_id.as_deref().and_then(|id| m.record(id));
    let target_text = target.and_then(|t| t.text.clone()).unwrap_or_default();
    let (action, selected_choice) = resolve_inbox_choice(m, pp);
    let claim = plain_multiline(pp.revision_text().unwrap_or(&pr.text));
    let (_, heading) = inbox_copy(&claim, parse_day(&pp.created_at));
    let primary_effect = match pr.op {
        ProposalOp::Add => "Saves this to Memory",
        ProposalOp::Confirm => "Confirms with the new source",
        ProposalOp::Supersede => "Replaces the saved version",
        ProposalOp::Retire => "Moves to retired history",
    };
    let primary_label = match pr.op {
        ProposalOp::Add => "Keep",
        ProposalOp::Confirm => "Confirm",
        ProposalOp::Supersede => "Update",
        ProposalOp::Retire => "Retire",
    };
    let show_original_choice = has_original_choice(pp);
    let (choice_one_ev, choice_two_ev) = if show_original_choice {
        let ev = choice_evidence(&pr.sources, &s.meetings);
        (ev.clone(), ev)
    } else {
        (
            choice_evidence(&pr.sources, &s.meetings),
            target
                .map(|claim| choice_evidence(&claim.sources, &s.meetings))
                .unwrap_or_default(),
        )
    };
    let choice_one = choice_card(
        ChoiceCard {
            digit: "1",
            title: if pp.revision_text().is_some() {
                "Use revised wording"
            } else {
                primary_label
            },
            detail: Some(pp.revision_text().unwrap_or(&pr.text)),
            evidence: choice_one_ev,
            effect: primary_effect,
            selected: selected_choice == 0,
            target: (pr.id.clone(), 0),
        },
        p,
    );
    let choice_two = if show_original_choice {
        Some(choice_card(
            ChoiceCard {
                digit: "2",
                title: "Use original wording",
                detail: Some(&pr.text),
                evidence: choice_two_ev,
                effect: "Saves the original suggestion without your comment",
                selected: selected_choice == 1,
                target: (pr.id.clone(), 1),
            },
            p,
        ))
    } else if pr.op != ProposalOp::Add && target.is_some() {
        Some(choice_card(
            ChoiceCard {
                digit: "2",
                title: "Keep current version",
                detail: Some(&target_text),
                evidence: choice_two_ev,
                effect: "Rejects this update and leaves memory unchanged",
                selected: selected_choice == 1,
                target: (pr.id.clone(), 1),
            },
            p,
        ))
    } else {
        None
    };
    let mut body = col()
        .w_full()
        .gap(Space::X12)
        .px(Space::X20)
        .pt(Space::X4)
        .pb(if overlay {
            super::ask::FADE_CLEAR
        } else {
            Space::X20 + Space::X4
        })
        .child(roles::SECTION.wrap(heading, p.ink).w_full())
        .child(roles::SMALL.wrap(&pr.rationale, p.soft))
        .child(choice_one)
        .children(choice_two)
        .children(proposal_comment(s, pp, p));
    if let Some(claim) = target {
        if show_original_choice && !target_text.is_empty() {
            body = body.child(
                col()
                    .w_full()
                    .gap(Space::X4)
                    .child(spaced_caps("Saved now", p))
                    .child(roles::SMALL.wrap(&target_text, p.soft).selectable(true))
                    .key("proposal-saved-now"),
            );
        }
        body = body.child(source_block(s, &claim.sources, "proposal-current", p));
    }
    let stale = target.is_some_and(|t| !pr.matches_target_version(t));
    if pr.op != ProposalOp::Add && target.is_none() {
        body = body.child(roles::SMALL.medium().wrap(
            "The claim this refers to is gone or no longer active. Accepting will refuse.",
            p.warn,
        ));
    } else if stale {
        body = body.child(roles::SMALL.medium().wrap(
            "This claim changed after the check suggested the update. Accepting will refuse. Reject it and let the next check look again.",
            p.warn,
        ));
    }
    body = body
        .child(hairline(p))
        .child(source_block(s, &pr.sources, &format!("pp-{}", pr.id), p));
    body = landing::comment_editor(body, s, k, pp, p);
    if let Some(e) = m.errors.get(&pr.id) {
        body = body.child(roles::SMALL.medium().wrap(e, p.warn).role("alert"));
    }
    let id2 = pr.id.clone();
    let mut foot = col().w_full().px(Space::X16).py(Space::X12).gap(Space::X8);
    if !m.migrated {
        foot = foot.child(roles::META.medium().wrap(
            "Upgrade your saved memory first, then approve this.",
            p.warn,
        ));
    }
    let shown = pp.clone();
    let (btn_text, btn_a11y) = match action {
        InboxAction::AcceptShown => (primary_label, "Accept this change to memory"),
        InboxAction::AcceptOriginal => ("Use original", "Use the original wording"),
        InboxAction::RejectCurrent => (
            "Keep current",
            "Keep the current version and reject this update",
        ),
    };
    let can_run = m.migrated && (action == InboxAction::AcceptOriginal || !unapplied_comment(pp));
    let accept = if can_run {
        kit_button(btn_text, ButtonVariant::Primary, p)
            .key("prop-accept")
            .child(super::widgets::keycap("\u{21b5}", p).a11y_hidden())
            .on_press(move |s: &mut State| match action {
                InboxAction::RejectCurrent => s.proposal_reject(&shown.proposal.id),
                InboxAction::AcceptOriginal => s.proposal_accept(&shown, AcceptChoice::Original),
                InboxAction::AcceptShown => s.proposal_accept(&shown, AcceptChoice::Shown),
            })
    } else {
        kit_button(btn_text, ButtonVariant::Neutral, p)
            .key("prop-accept")
            .dim(0.5)
    };
    foot = foot.child(
        row()
            .flex_wrap()
            .gap(Space::X8)
            .items_center()
            .child(accept.label(btn_a11y))
            .child({
                let reject_key = id2.clone();
                kit_button("Reject", ButtonVariant::Neutral, p)
                    .key("prop-reject")
                    .child(super::widgets::keycap("X", p).a11y_hidden())
                    .label("Reject this suggestion")
                    .on_press(move |s: &mut State| s.proposal_reject(&id2))
                    .on_key(move |s: &mut State, event, tx| {
                        if event.key == Key::Enter
                            && event.mods == rune::Mods::default()
                            && !tx.key_repeat()
                        {
                            s.proposal_reject(&reject_key);
                            true
                        } else {
                            false
                        }
                    })
            }),
    );
    panel_frame(
        "memory-panel",
        panel_top_beside_ask(s, "Decision", "Memory", overlay, |s| s.close_record(), p),
        super::widgets::scroll(body, "memory-panel-scroll"),
        foot,
        p,
    )
}

fn candidate_panel(
    s: &State,
    k: &Kit,
    c: &sidenote::core::memory::MigrationCandidate,
    overlay: bool,
    p: Palette,
) -> El {
    let r = &c.record;
    let mut body = col()
        .w_full()
        .gap(16.0)
        .px(20.0)
        .pt(4.0)
        .pb(24.0)
        .child(
            row()
                .flex_wrap()
                .gaps(6.0, 6.0)
                .child(badge("Candidate", p.ink, Some(p.chip)))
                .child(badge(kind_one(r.record_type), p.soft, Some(p.chip)))
                .child(if c.ambiguous {
                    badge("May hold more than one claim", p.open, Some(p.chip))
                } else {
                    el()
                })
                .child(if c.uncited {
                    badge("No citation", p.warn, Some(p.warnbg))
                } else {
                    el()
                }),
        )
        .child(prose(
            s,
            k,
            p,
            r.text.as_deref().unwrap_or_default(),
            &format!("mcand-{}", r.id),
            15.0,
        ));
    let mut props = col().w_full().gap(6.0);
    if let Some(n) = &r.project {
        props = props.child(prop_row(
            "Group",
            row()
                .gap(8.0)
                .items_center()
                .min_h(24.0)
                .child(dot(7.0, p.soft))
                .child(roles::CONTROL.wrap(n, p.ink)),
            p,
        ));
    }
    props = props.child(prop_row(
        "Old text",
        roles::SMALL
            .wrap(format!("Line {} of company.md", c.line), p.ink)
            .mt(2.0),
        p,
    ));
    body = body
        .child(props)
        .child(hairline(p))
        .child(source_block(s, &r.sources, &format!("mc-{}", r.id), p))
        .child(roles::META.wrap("Imported dates stay unknown unless the old text states them. Approving the migration does not say each claim is freshly confirmed.", p.faint));
    let foot = row().w_full().px(16.0).py(12.0).child(roles::META.wrap(
        "This is a candidate. Nothing is saved until you accept the migration.",
        p.soft,
    ));
    panel_frame(
        "memory-panel",
        panel_top_beside_ask(s, "Candidate", "Memory", overlay, |s| s.close_record(), p),
        super::widgets::scroll(body, "memory-panel-scroll"),
        foot,
        p,
    )
}

pub(super) enum PanelTarget<'a> {
    Candidate(&'a MigrationCandidate),
    Proposal(&'a PendingProposal),
    Record(&'a MemoryRecord),
}

impl MemState {
    pub(super) fn panel_target(&self) -> Option<PanelTarget<'_>> {
        if let Some(proposal) = self.dirty_proposal() {
            return Some(PanelTarget::Proposal(proposal));
        }
        let id = self.cursor.as_deref().filter(|_| self.panel)?;
        if !self.migrated {
            self.preview
                .as_ref()?
                .candidates
                .iter()
                .find(|c| c.record.id == id)
                .map(PanelTarget::Candidate)
        } else {
            self.proposals
                .iter()
                .find(|p| p.proposal.id == id)
                .map(PanelTarget::Proposal)
                .or_else(|| self.record(id).map(PanelTarget::Record))
        }
    }
}

pub(super) fn refresh_status(m: &MemState, p: Palette) -> El {
    if m.refresh_pending {
        roles::META.wrap("Updating...", p.faint).role("status")
    } else if let Some(error) = &m.refresh_error {
        roles::SMALL.wrap(error, p.warn).role("alert")
    } else {
        el()
    }
}

pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let m = &s.memory;
    let target = m.panel_target();
    let (list_w, panel_w, overlay) = split_geometry(s, target.is_some());
    let shown = target.map(|target| match target {
        PanelTarget::Candidate(c) => candidate_panel(s, k, c, overlay, p),
        PanelTarget::Proposal(proposal) => proposal_panel(s, k, proposal, overlay, p),
        PanelTarget::Record(record) => record_panel(s, k, record, overlay, p),
    });
    let mut pane = col()
        .key("memory-pane")
        .focusable(true)
        .tab_index(-1)
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .fill(p.bg)
        .child(super::diary::return_link(s, p));
    if let Some(error) = &m.refresh_error {
        let banner = error_state("Memory could not load", error, None, p);
        let banner = col().w_full().px(16.0).child(banner);
        pane = pane.child(state_message(banner, "memory-load-error"));
    } else if !m.snapshot_loaded {
        let loading = loading_state("Loading Memory...", s, p)
            .role("status")
            .px(16.0);
        pane = pane.child(state_message(loading, "memory-loading"));
    }
    let strip = if let Some(note) = &m.notice {
        let dismiss = super::widgets::action("Dismiss", p)
            .key("memory-notice-dismiss")
            .on_press(|s: &mut State| s.memory.notice = None);
        Some(
            super::widgets::status_notice(note, &super::icons::FLAG, p)
                .key("memory-notice")
                .child(dismiss),
        )
    } else {
        s.notice.as_ref().map(|note| notice_bar(note, p))
    };
    pane = pane.children(page_notices(strip));
    if let Some(result) = &m.result {
        pane = pane.child(
            col().w_full().px(Space::X16).pt(Space::X8).child(
                notice_surface(NoticeVariant::Info, p)
                    .key("memory-result")
                    .role("status")
                    .child(
                        row()
                            .w_full()
                            .gap(Space::X12)
                            .items_center()
                            .child(roles::CONTROL.wrap(result, p.ink).grow(1.0).min_w(0.0))
                            .child(
                                kit_button("Dismiss", ButtonVariant::Ghost, p)
                                    .key("memory-result-dismiss")
                                    .on_press(|s: &mut State| s.memory.result = None),
                            ),
                    ),
            ),
        );
    }
    pane.child(
        list_and_panel(
            list_column(s, k, p, narrow, list_w, layer),
            shown,
            panel_w,
            overlay,
            "memory-top",
            p,
        )
        .key("memory-columns"),
    )
    .children(bulk::bar(s, p))
    .child(super::ask::overlay(s, k, p, layer))
}

// ---- the keyboard --------------------------------------------------------------------------

fn move_cursor(s: &mut State, delta: isize, tx: &mut Tx) {
    if s.block_comment_change(None) {
        return;
    }
    let ids = s.memory.shown_ids_in(&s.meetings);
    if ids.is_empty() {
        return;
    }
    let at = s
        .memory
        .cursor
        .as_ref()
        .and_then(|c| ids.iter().position(|i| i == c));
    let deck = layout::pending_only(s.memory.tab) && layout::shows_deck(&s.memory);
    let next = match at {
        Some(i) if s.memory.keyboard || s.memory.panel => {
            (i as isize + delta).clamp(0, ids.len() as isize - 1) as usize
        }
        Some(i) => i,
        None if delta < 0 => ids.len() - 1,
        None if delta > 0 && deck => usize::from(ids.len() > 1),
        None => 0,
    };
    s.memory.keyboard = true;
    let id = ids[next].clone();
    if s.memory.cursor.as_deref() != Some(id.as_str()) {
        s.memory.inbox_choice = None;
    }
    let prefix = if !s.memory.migrated {
        "mcand"
    } else if s.memory.proposals.iter().any(|pp| pp.proposal.id == id) {
        "mprop"
    } else {
        "mrow"
    };
    tx.scroll_into_view(format!("{prefix}-{id}"));
    if !s.memory.typing() {
        tx.blur();
    }
    if s.memory.panel {
        s.open_memory_detail(&id, s.memory.diary_claim_only);
    } else {
        s.memory.cursor = Some(id);
    }
}

/// The Memory page's keys. Letters only count while no text box has the keyboard and no draft is dirty.
pub fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if s.memory.bulk_ask.is_some() && e.key == Key::Escape {
        s.bulk_cancel();
        return true;
    }
    if matrix::page_key(s, e, tx) {
        return true;
    }
    if ledger::page_key(s, e, tx) {
        return true;
    }
    let inbox_keys_ok = !s.memory.typing()
        && !s.memory.has_unsaved_draft()
        && !s.memory.editing
        && !s.memory.bulk_busy
        && s.memory.bulk_ask.is_none();
    let plain = !(e.mods.cmd || e.mods.ctrl || e.mods.alt || e.mods.logo);
    let plain_letter = plain && !e.mods.shift;
    let active_proposal = visible_panel_proposal(s);
    if let Key::Text(t) = &e.key {
        if plain_letter && (t == "z" || t == "Z") && inbox_keys_ok {
            s.memory_undo_last();
            return true;
        }
        if plain && !tx.key_repeat() && inbox_keys_ok {
            if t == "1" {
                if let Some(pp) = &active_proposal {
                    tx.blur();
                    s.memory.inbox_choice = Some((pp.proposal.id.clone(), 0));
                    return true;
                }
            } else if t == "2" {
                if let Some(pp) = &active_proposal {
                    let target = pp
                        .proposal
                        .target_id
                        .as_deref()
                        .and_then(|id| s.memory.record(id));
                    if proposal_has_second_choice(pp, target) {
                        tx.blur();
                        s.memory.inbox_choice = Some((pp.proposal.id.clone(), 1));
                        return true;
                    }
                }
            } else if t.eq_ignore_ascii_case("x") {
                if let Some(pp) = &active_proposal {
                    s.proposal_reject(&pp.proposal.id);
                    return true;
                }
            } else if t.eq_ignore_ascii_case("j") {
                move_cursor(s, 1, tx);
                return true;
            } else if t.eq_ignore_ascii_case("k") {
                move_cursor(s, -1, tx);
                return true;
            }
        }
    }
    match &e.key {
        Key::Down => move_cursor(s, 1, tx),
        Key::Up => move_cursor(s, -1, tx),
        Key::Enter if plain && !tx.key_repeat() && inbox_keys_ok => {
            let enter_allowed =
                match tx.focused() {
                    None
                    | Some(
                        "memory-pane"
                        | "memory-panel"
                        | "memory-panel-scroll"
                        | "memory-deck-card"
                        | "prop-accept",
                    ) => true,
                    Some(key) => s.memory.cursor.as_deref().is_some_and(|id| {
                        key == format!("mprop-{id}") || key == format!("mrow-{id}")
                    }),
                };
            if !enter_allowed {
                return false;
            }
            if let Some(pp) = active_proposal {
                apply_inbox_choice(s, &pp);
                return true;
            }
            match s.memory.cursor.clone() {
                Some(id)
                    if s.memory.keyboard && s.memory.shown_ids_in(&s.meetings).contains(&id) =>
                {
                    s.open_memory_detail(&id, s.memory.diary_claim_only);
                }
                _ => return false,
            }
        }
        Key::Escape => {
            if s.block_comment_change(None) {
                return true;
            }
            if s.memory.ask.is_some() {
                s.memory.ask = None;
            } else if s.memory.panel {
                s.close_record();
            } else if s.memory.person_menu {
                s.memory.person_menu = false;
                s.memory.person_query = TextEdit::default();
            } else if s.memory.filter_menu {
                s.memory.filter_menu = false;
            } else if s.memory.project_menu {
                s.memory.project_menu = false;
            } else if !s.memory.search.text.is_empty() {
                s.memory.search = TextEdit::default();
            } else if s.memory.settle_all {
                s.memory.settle_all = false;
                s.memory.settle_meeting = None;
            } else if s.memory.meeting.is_some() {
                s.memory.meeting = None;
                s.reconcile_memory_selection();
            } else {
                s.go_home();
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
pub(super) fn sample_proposal() -> PendingProposal {
    serde_json::from_value(serde_json::json!({
        "id": "sample", "op": "add", "record_type": "decision",
        "text": "The synthetic workshop will use the library entrance.",
        "project": "Workshop", "sources": [], "rationale": "Synthetic proposal.",
        "status": "pending", "created_at": "2026-11-01T00:00:00Z"
    }))
    .unwrap()
}

/// Waits for Memory workers' own events so a slow runner cannot fail on a clock.
#[cfg(test)]
pub(super) fn wait_for_workers(rt: &mut rune::Runtime<State>) {
    while rt.state.memory.refresh_pending
        || rt.state.memory.preview_running
        || rt.state.memory.bulk_busy
    {
        let event = rt.state.events_rx.recv().unwrap();
        rt.update(|s, _| s.apply_event(event));
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Env, Runtime, text::TextSystem};
    use sidenote::core::{self, memory::MemoryFile};
    use std::{fs, path::Path};

    fn memory_page_state(migrated: bool) -> State {
        let mut state = State::new();
        state.go_home();
        state.sidebar_open.set(true);
        state.config.features.memory = true;
        state.memory_open = true;
        state.memory = MemState::default();
        state.memory.migrated = migrated;
        state
    }

    fn render_memory_page(state: State, width: f32) -> Runtime<State> {
        state.app_w.set(width);
        let mut rt = Runtime::with_text(
            state,
            super::super::view,
            (width, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn page_rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        rt.presented(key)
            .unwrap_or_else(|| panic!("Missing {key}"))
            .0
    }

    #[test]
    fn annotation_source_row_opens_the_note_at_the_step() {
        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        s.config.features.annotations = true;
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        s.annotations.captures =
            sidenote::core::annotations::scan(&fixtures.join("tests/fixtures/annotations"))
                .captures;
        s.annotations.open = true;
        let mut rt = Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                let capture = &s.annotations.captures[0];
                let source = MemorySource::from_annotation_frame(capture, 2).unwrap();
                col().child(source_block(s, std::slice::from_ref(&source), "test", p))
            },
            (640.0, 400.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        click_memory_key(&mut rt, "test-0-annotation");
        let folder = rt.state.annotations.captures[0].folder.clone();
        assert_eq!(rt.state.annotations.selected.as_ref(), Some(&folder));
        assert_eq!(rt.state.annotations.filmstrip_step, 1);

        rt.update(|s, _| s.config.features.annotations = false);
        rt.frame(0.0);
        assert!(rt.find("test-0-annotation").is_none());
    }

    fn memory_key(rt: &mut Runtime<State>, key: Key) {
        rt.key(key.into());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn press_memory_button(rt: &mut Runtime<State>, key: &str) {
        rt.update(|_, tx| tx.focus(key, true));
        rt.frame(0.0);
        memory_key(rt, Key::Text(" ".into()));
    }

    fn force_list(rt: &mut Runtime<State>) {
        rt.update(|s, _| s.memory.layout_choice = layout::LayoutChoice::List);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn has_text(rt: &Runtime<State>, text: &str) -> bool {
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some(text))
    }

    fn deck_shows(rt: &Runtime<State>, text: &str) -> bool {
        rt.elements().iter().any(|el| {
            !el.exiting
                && el.text.as_deref() == Some(text)
                && el.path.split('/').any(|key| key == "memory-deck-card")
        })
    }

    fn click_memory_key(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn select_memory_item(rt: &mut Runtime<State>, label: &str) {
        let item = rt
            .elements()
            .into_iter()
            .find(|el| !el.exiting && el.text.as_deref() == Some(label))
            .unwrap_or_else(|| panic!("Missing Memory menu item {label}"));
        let key = item
            .path
            .split('/')
            .find(|key| key.contains("-menu-item"))
            .unwrap();
        rt.update(|_, tx| tx.focus(key, true));
        rt.frame(0.0);
        rt.key(Key::Text(" ".into()).into());
        rt.settle_all();
        rt.frame(0.0);
    }

    fn assert_checked_state(rt: &Runtime<State>, label: Option<&str>) {
        let state_labels = ["Active", "Not recently confirmed", "Retired and superseded"];
        let selected: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|el| {
                !el.exiting
                    && el.role == "menuitemcheckbox"
                    && el.item_selected
                    && el
                        .label
                        .as_deref()
                        .is_some_and(|l| state_labels.contains(&l))
            })
            .filter_map(|el| el.label)
            .collect();
        assert_eq!(selected, label.into_iter().collect::<Vec<_>>());
    }

    fn migrated_snapshot() -> Snapshot {
        let mut loaded = snapshot(7, "");
        loaded.file.file.migration = Some(sidenote::core::memory::MigrationInfo {
            version: 1,
            source_path: "local/memory/company.legacy.md".into(),
            fingerprint: "synthetic".into(),
            accepted_at: "2026-11-01T00:00:00Z".into(),
        });
        loaded
    }

    fn assert_memory_page_geometry(scoped: bool) {
        let widths = [
            1650.0_f32, 1440.0, 1320.0, 1280.0, 900.0, 820.0, 640.0, 390.0, 360.0,
        ];
        for (width, docked) in widths.into_iter().flat_map(|w| [(w, true), (w, false)]) {
            let sidebar = if docked && width >= 820.0 { 205.0 } else { 0.0 };
            let mut state = memory_page_state(true);
            super::super::scene_sidebar(&mut state, docked);
            let mut record = synthetic_record("sample", RecordType::Decision, "Synthetic workshop");
            record.text =
                Some("The invented lighthouse team will catalogue the northern islands".into());
            if scoped {
                state.memory.meeting = Some("synthetic-workshop".into());
                record.sources.push(MemorySource::Meeting {
                    reference: "[[synthetic-workshop]]".into(),
                });
            }
            state.memory.records = vec![record];
            state.memory.layout_choice = layout::LayoutChoice::List;
            let mut rt = render_memory_page(state, width);
            rt.set_viewport((width, 480.0), 1.0);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.state.sidebar_docked(), sidebar > 0.0);
            let title_width = rt
                .text
                .measure("Memory", display(PAGE_TITLE).lh(32.0), 1.0)
                .0;
            let rect = |key| page_rect(&rt, key);
            let shell = rect("page-shell");
            let frame = rect("page-frame");
            let gutter = if shell[2] >= 780.0 { 32.0 } else { 16.0 };
            let content_w = frame[2] - 2.0 * gutter;
            let title = rect("memory-title");
            let meta = rect(if scoped {
                "memory-meeting"
            } else {
                "memory-count"
            });
            assert_eq!(title[0], frame[0] + gutter);
            assert_eq!(title[3], 32.0);
            assert!(title[2] <= content_w);
            assert!(title[2] + 1.0 >= title_width, "Memory at {width}");
            assert!(
                meta[2] >= Size::SEARCH_W.min(content_w),
                "subtitle at {width}"
            );
            assert_eq!(meta[1] - (title[1] + title[3]), 4.0);
            let pills = rect("memory-views");
            let record = rect("mrow-sample");
            assert_eq!((pills[0], record[0]), (title[0], title[0]));
            assert_eq!(record[2], content_w);
            let view = rect("memory-layout");
            for line in [title, meta] {
                assert!(
                    line[0] + line[2] <= view[0] || line[1] + line[3] <= view[1],
                    "header at {width}"
                );
            }
            let search = rect("mem-search");
            assert!(
                search[0] >= frame[0] + gutter
                    && search[0] + search[2] <= frame[0] + frame[2] - gutter + 1.0,
                "search at {width}"
            );
            assert_eq!(title[0] + content_w, frame[0] + frame[2] - gutter);
            let [_, _, ask_w, ask_h] = rect("ask-pill");
            assert_eq!([ask_w, ask_h], [640.0_f32.min(shell[2] - 32.0), 48.0]);
        }
    }

    #[test]
    fn memory_overflow_keyboard_opens_each_view_and_picker() {
        for width in [360.0, 1320.0] {
            let state = memory_page_state(true);
            state.sidebar_open.set(width > 1000.0);
            let mut rt = render_memory_page(state, width);
            for (suffix, choice) in [
                ("Deck", layout::LayoutChoice::Deck),
                ("Matrix", layout::LayoutChoice::Matrix),
                ("Ledger", layout::LayoutChoice::Ledger),
                ("List", layout::LayoutChoice::List),
            ] {
                press_memory_button(&mut rt, "memory-layout");
                let key = format!("memory-layout-{suffix}");
                let [x, _, w, _] = page_rect(&rt, &key);
                assert!(x >= 0.0 && x + w <= width);
                press_memory_button(&mut rt, &key);
                assert_eq!(rt.state.memory.layout_choice, choice);
                assert!(!rt.state.memory.more_open);
            }
            press_memory_button(&mut rt, "memory-layout");
            press_memory_button(&mut rt, "memory-person-pill");
            assert!(rt.find("memory-person-search").is_some());
            select_memory_item(&mut rt, "All people");
            press_memory_button(&mut rt, "memory-layout");
            press_memory_button(&mut rt, "memory-filter");
            assert!(has_text(&rt, "Type"));
        }
    }

    #[test]
    fn choosing_a_memory_layout_keeps_the_switcher_and_tabs_in_place() {
        for width in [1536.0, 900.0, 390.0] {
            for tab in [Tab::Review, Tab::Accepted] {
                let mut state = memory_page_state(true);
                state.sidebar_open.set(width > 1000.0);
                state.memory.tab = tab;
                state.memory.records = vec![synthetic_record(
                    "sample",
                    RecordType::Decision,
                    "Synthetic workshop",
                )];
                state.memory.layout_choice = layout::LayoutChoice::List;
                let mut rt = render_memory_page(state, width);
                let place = |rt: &Runtime<State>| {
                    [
                        "memory-layout",
                        "memory-view-Accepted",
                        "memory-view-Pending",
                        "mem-search",
                    ]
                    .map(|key| page_rect(rt, key))
                };
                let before = place(&rt);
                for key in ["Deck", "Matrix", "Ledger", "List"] {
                    click_memory_key(&mut rt, "memory-layout");
                    click_memory_key(&mut rt, &format!("memory-layout-{key}"));
                    let now = place(&rt);
                    assert!(
                        now.iter()
                            .flatten()
                            .zip(before.iter().flatten())
                            .all(|(now, before)| (now - before).abs() < 1.0),
                        "{key} at {width}: {now:?} was {before:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn kept_cards_show_saved_memory_and_never_the_to_close_text() {
        for tab in [Tab::Accepted, Tab::All] {
            let mut state = memory_page_state(true);
            state.memory.tab = tab;
            state.memory.layout_choice = layout::LayoutChoice::Deck;
            state.memory.apply_snapshot(migrated_snapshot());
            let mut rt = render_memory_page(state, 1320.0);
            assert!(!has_text(&rt, "All caught up"));
            assert!(has_text(&rt, "No memories saved yet"));
            assert!(has_text(
                &rt,
                "New suggestions wait in To close so you can approve, edit, or dismiss them before anything is saved."
            ));
            rt.update(|s, _| {
                s.memory.records = vec![synthetic_record(
                    "sample",
                    RecordType::Decision,
                    "Synthetic workshop",
                )];
            });
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.find("mrow-sample").is_some());
            assert_eq!(rt.state.memory.shown_ids(), ["sample"]);
        }
    }

    #[test]
    fn memory_search_placeholder_fits_at_390_px() {
        for dark in [false, true] {
            let mut state = memory_page_state(true);
            state.sidebar_open.set(false);
            state.memory.records = vec![synthetic_record(
                "sample",
                RecordType::Decision,
                "Synthetic workshop",
            )];
            let mut rt = render_memory_page(state, 390.0);
            rt.set_system_dark(dark);
            rt.set_viewport((390.0, 780.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);
            let placeholder_w = rt
                .text
                .measure("Search memory", rune::TextStyle::new(13.0, 400.0), 1.0)
                .0;
            let elements = rt.elements();
            let search = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("mem-search"))
                .expect("mem-search");
            let input = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("input") && e.path.starts_with(&search.path))
                .expect("memory search input");
            assert!(
                input.rect[2] >= placeholder_w,
                "placeholder needs {placeholder_w} pt, input has {:?}",
                input.rect
            );
        }
    }

    #[test]
    fn memory_entry_opens_the_combined_page_with_the_ask_anchor() {
        const ID: &str = "y3a3-ask-anchor-claim";
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        file.records = vec![synthetic_record(ID, RecordType::Decision, "Workshop")];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        assert!(rt.state.on_memory());
        force_list(&mut rt);
        assert!(rt.find("memory-browse").is_none() && rt.find("memory-breadcrumb").is_none());
        assert!(rt.find(&format!("mrow-{ID}")).is_some());
        assert!(rt.elements().iter().any(|el| {
            el.key.as_deref() == Some("memory-view-Accepted")
                && el.path.split('/').any(|key| key == "memory-landing")
        }));
        let pill = page_rect(&rt, "ask-pill");
        let [x, _, w, _] = page_rect(&rt, "memory-landing");
        let [_, y, _, h] = page_rect(&rt, "ask-overlay");
        assert_eq!(pill, [x + (w - 640.0) / 2.0, y + h - 62.0, 640.0, 48.0]);
        click_memory_key(&mut rt, "ask-input");
        assert!(rt.state.ask_open && rt.state.question.text.is_empty());
        memory_key(&mut rt, Key::Escape);
        assert!(!rt.state.ask_open && !rt.state.question.focused);
        assert_eq!(page_rect(&rt, "ask-pill"), pill);

        click_memory_key(&mut rt, "ask-input");
        memory_key(&mut rt, Key::Text("What did we decide?".into()));
        assert!(rt.state.ask_open);
        assert_eq!(rt.state.question.text, "What did we decide?");
        assert_eq!(page_rect(&rt, "ask-pill"), pill);
    }

    #[test]
    fn diary_claim_scope_is_clearable_and_released_by_search() {
        let root = tempfile::tempdir().unwrap();
        let mut accepted = sample_proposal();
        accepted.proposal.id = "diary-workshop-claim".into();
        accepted.proposal.text = "Save a map of the venue.".into();
        let mut file = migrated_snapshot().file.file;
        file.proposals = vec![accepted.clone(), sample_proposal()];
        let store = seed_memory(root.path(), &file);
        store.accept_shown(&accepted, AcceptChoice::Shown).unwrap();
        let saved = store.load().unwrap();
        let id = &saved.records[0].id;
        let date = parse_day(&saved.events[0].at).unwrap();
        let mut rt = open_memory_fixture(root.path());
        force_list(&mut rt);
        for search in [true, false] {
            rt.update(|s, _| s.open_check());
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            click_memory_key(&mut rt, &format!("diary-fold-{date}:outcomes"));
            press_memory_button(&mut rt, &format!("diary-memory-{date}-{id}"));
            wait_memory(&mut rt);
            let mut elements = rt.elements().into_iter();
            let chip = elements
                .find(|el| el.key.as_deref() == Some("memory-clear-diary"))
                .unwrap();
            assert_eq!(chip.role, "button");
            assert_eq!(chip.label.as_deref(), Some("Clear Saved claims from Diary"));
            assert!(chip.focusable && has_text(&rt, "Saved claims from Diary"));
            assert!(rt.find("mprop-sample").is_none());
            if search {
                click_memory_key(&mut rt, "mem-search");
                memory_key(&mut rt, Key::Text("library".into()));
            } else {
                press_memory_button(&mut rt, "memory-clear-diary");
                assert!(rt.find(&format!("mrow-{id}")).is_some());
            }
            assert!(rt.find("memory-clear-diary").is_none());
            assert!(rt.find("mprop-sample").is_some());
        }
    }

    #[test]
    fn memory_landing_uses_the_shared_shell_and_header() {
        assert_memory_page_geometry(false);
    }

    #[test]
    fn scoped_memory_landing_uses_the_shared_shell_and_header() {
        assert_memory_page_geometry(true);
    }

    #[test]
    fn memory_landing_uses_the_shared_empty_state() {
        for (tab, title, body) in [
            (
                Tab::All,
                "No memories saved yet",
                "SideNote builds memory from your meetings and asks before saving anything new.",
            ),
            (
                Tab::Review,
                "All caught up",
                "When SideNote spots new facts, decisions, or commitments in your meetings, they wait here for your approval.",
            ),
        ] {
            let mut state = memory_page_state(true);
            state.memory.tab = tab;
            state.memory.apply_snapshot(migrated_snapshot());
            let rt = render_memory_page(state, 360.0);
            let elements = rt.elements();
            let rect = |label| {
                elements
                    .iter()
                    .find(|el| el.text.as_deref() == Some(label))
                    .unwrap()
                    .rect
            };
            let [title_x, title_y, title_w, title_h] = rect(title);
            let [body_x, body_y, body_w, _] = rect(body);
            let [header_x, _, header_w, _] = page_rect(&rt, "screen-header");
            assert_eq!((title_x, title_w), (header_x, header_w));
            assert_eq!((body_x, body_w), (header_x, header_w));
            assert_eq!(
                body_y - (title_y + title_h),
                crate::ui::kit::tokens::Space::X6
            );
        }
    }

    #[test]
    fn empty_proposal_hint_depends_on_hidden_work_in_this_tab() {
        let _paths = crate::test_paths::scoped();
        for (tab, query, expected) in [
            (Tab::Conflicts, "", "No conflicts"),
            (Tab::Conflicts, "northwind", "No conflicts"),
            (
                Tab::Review,
                "northwind-unmatched",
                "No suggestions match these filters",
            ),
        ] {
            let mut state = memory_page_state(true);
            state.memory.snapshot_loaded = true;
            state.memory.tab = tab;
            state.memory.proposals = vec![sample_proposal()];
            state.memory.search = TextEdit::new(query);
            let rt = render_memory_page(state, 1320.0);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| !e.exiting && e.text.as_deref() == Some(expected))
            );
        }
    }

    #[test]
    fn memory_renders_pending_failed_empty_and_populated_reads() {
        const ERROR: &str = "Reopen Memory or Diary to try again.";
        for (tab, empty, row_key) in [
            (Tab::All, "No memories saved yet", "mrow-sample"),
            (Tab::Review, "All caught up", "mprop-sample"),
        ] {
            let mut state = memory_page_state(true);
            state.memory.tab = tab;
            let initial = state.memory.begin_refresh(false).unwrap();
            let mut rt = render_memory_page(state, 1320.0);
            assert!(!has_text(&rt, empty));
            assert!(has_text(&rt, "Loading Memory..."));

            rt.update(|s, _| {
                s.memory.finish_refresh(initial, 7, Err(ERROR.into()));
            });
            rt.frame(0.0);
            assert!(!has_text(&rt, empty));
            assert!(has_text(&rt, "Memory could not load") && has_text(&rt, ERROR));

            rt.update(|s, _| {
                let generation = s.memory.begin_refresh(false).unwrap();
                s.memory
                    .finish_refresh(generation, 7, Ok(migrated_snapshot()));
            });
            rt.frame(0.0);
            assert!(has_text(&rt, empty));
            assert!(!has_text(&rt, "Memory could not load") && !has_text(&rt, "Loading Memory..."));

            rt.update(|s, _| {
                let generation = s.memory.begin_refresh(false).unwrap();
                let mut loaded = migrated_snapshot();
                loaded.file.file.records =
                    vec![synthetic_record("sample", RecordType::Decision, "Workshop")];
                loaded.file.file.proposals = vec![sample_proposal()];
                s.memory.finish_refresh(generation, 7, Ok(loaded));
            });
            rt.frame(0.0);
            assert!(rt.find(row_key).is_some());
            assert!(!has_text(&rt, empty));

            rt.update(|s, _| {
                s.memory.begin_refresh(false);
            });
            rt.frame(0.0);
            assert!(!has_text(&rt, "Loading Memory...") && rt.find(row_key).is_some());
            rt.update(|s, _| {
                s.memory
                    .finish_refresh(s.memory.refresh_generation, 7, Err(ERROR.into()));
            });
            rt.frame(0.0);
            assert!(has_text(&rt, ERROR) && rt.find(row_key).is_some());
            assert!(!has_text(&rt, empty));
        }
    }

    #[test]
    fn memory_search_keeps_the_saved_record_result_separate_from_proposals() {
        const NO_MATCH: &str = "Try a different search, or press Enter to ask SideNote.";
        let mut state = memory_page_state(false);
        let mut loaded = migrated_snapshot();
        loaded.file.file.records =
            vec![synthetic_record("other", RecordType::Decision, "Workshop")];
        loaded.file.file.proposals = vec![sample_proposal()];
        state.memory.apply_snapshot(loaded);
        state.memory.layout_choice = layout::LayoutChoice::List;
        state.memory.search = TextEdit::new("library");
        let generation = state.memory.begin_refresh(false).unwrap();
        let mut rt = render_memory_page(state, 1320.0);
        assert!(rt.find("mprop-sample").is_some());
        assert!(!has_text(&rt, NO_MATCH));

        rt.update(|s, _| {
            let mut loaded = migrated_snapshot();
            loaded.file.file.records = std::mem::take(&mut s.memory.records);
            loaded.file.file.proposals = std::mem::take(&mut s.memory.proposals);
            s.memory.finish_refresh(generation, 7, Ok(loaded));
        });
        rt.frame(0.0);
        assert!(rt.find("mprop-sample").is_some());
        assert!(has_text(&rt, "No saved memories match"));
        assert!(has_text(&rt, NO_MATCH));
        assert!(!has_text(&rt, "No memories saved yet"));
    }

    #[test]
    fn memory_search_ignores_extra_spaces_in_every_layout() {
        crate::test_paths::isolate();
        let claims = |state: &mut State| {
            for (id, text, person, project) in [
                (
                    "hit",
                    "Northwind  site\nvisit",
                    "Avery  Reed",
                    "Contoso  rollout",
                ),
                ("miss", "Fabrikam launch", "Blake Bell", "Workshop"),
            ] {
                let mut record = synthetic_record(id, RecordType::Decision, project);
                record.text = Some(text.into());
                record.people = vec![person.into()];
                state.memory.records.push(record);
                let mut waiting = sample_proposal();
                waiting.proposal.id = format!("new-{id}");
                waiting.proposal.text = text.into();
                waiting.proposal.rationale = format!("Heard in  {project}");
                waiting.proposal.people = vec![person.into()];
                state.memory.proposals.push(waiting);
            }
        };
        let search = |rt: &mut Runtime<State>, typed: &str| {
            rt.update(|s, _| s.memory.search = TextEdit::new(typed));
            rt.settle_all();
            rt.frame(0.0);
        };
        let shown = |rt: &Runtime<State>, key: &str| {
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(key))
        };
        let tab_label = |rt: &Runtime<State>, label: &str| {
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.label.as_deref() == Some(label))
        };
        let rows = ["mrow-hit", "mprop-new-hit"];
        let other_rows = ["mrow-miss", "mprop-new-miss"];
        for (choice, hits, misses) in [
            (layout::LayoutChoice::List, rows, other_rows),
            (layout::LayoutChoice::Deck, rows, other_rows),
            (
                layout::LayoutChoice::Matrix,
                ["memory-matrix-fact-hit", "memory-matrix-fact-new-hit"],
                ["memory-matrix-fact-miss", "memory-matrix-fact-new-miss"],
            ),
            (
                layout::LayoutChoice::Ledger,
                ["memory-ledger-fact-hit", "memory-ledger-fact-new-hit"],
                ["memory-ledger-person-blake-bell"; 2],
            ),
        ] {
            let mut state = memory_page_state(true);
            state.memory.tab = Tab::All;
            state.memory.layout_choice = choice;
            claims(&mut state);
            let mut rt = render_memory_page(state, 1320.0);
            for (typed, all) in [
                (" northwind site", false),
                ("Northwind   site visit", false),
                ("   ", true),
            ] {
                search(&mut rt, typed);
                for key in hits {
                    assert!(shown(&rt, key), "{key} {typed:?}");
                }
                for key in misses {
                    assert_eq!(shown(&rt, key), all, "{key} {typed:?}");
                }
                let count = if all { 2 } else { 1 };
                assert!(tab_label(&rt, &format!("Kept {count}")), "{typed:?}");
                assert!(tab_label(&rt, &format!("To close {count}")), "{typed:?}");
            }
            for (typed, ids) in [
                (" contoso   rollout", vec!["new-hit", "hit"]),
                ("avery reed", vec!["hit"]),
            ] {
                search(&mut rt, typed);
                assert_eq!(rt.state.memory.shown_ids(), ids, "{typed:?}");
            }
        }

        let mut state = memory_page_state(true);
        state.memory.tab = Tab::Review;
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        claims(&mut state);
        let mut clash = state.memory.proposals[0].clone();
        clash.proposal.id = "clash".into();
        clash.proposal.op = ProposalOp::Supersede;
        state.memory.proposals.push(clash);
        let mut rt = render_memory_page(state, 1320.0);
        search(&mut rt, " northwind site");
        assert!(shown(&rt, "memory-deck-conflicts"));

        let mut state = memory_page_state(false);
        claims(&mut state);
        let mut rt = render_memory_page(state, 1320.0);
        search(&mut rt, " northwind site");
        let suggests = |text: &str| {
            rt.elements().iter().any(|e| {
                e.text
                    .as_deref()
                    .is_some_and(|t| normalize_search_text(t).starts_with(text))
            })
        };
        assert!(suggests("suggested: northwind site"));
        assert!(!suggests("suggested: fabrikam launch"));
    }

    #[test]
    fn memory_skim_shows_a_completed_preview_with_no_importable_claims() {
        let root = tempfile::tempdir().unwrap();
        let store = MemoryStore::new(root.path().to_path_buf());
        std::fs::create_dir(root.path().join("memory")).unwrap();
        std::fs::write(root.path().join("memory/company.md"), "# Workshop notes\n").unwrap();
        let loaded = Snapshot::read(&store, false).unwrap();
        assert!(loaded.legacy.contains("Workshop notes"));
        assert!(loaded.preview.as_ref().unwrap().candidates.is_empty());
        let mut state = memory_page_state(true);
        state.memory.apply_snapshot(loaded);
        let mut rt = render_memory_page(state, 1320.0);
        let (x, y) = rt.find("mig-skim").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
        assert!(rt.state.memory.before == Before::Candidates);
        assert!(has_text(&rt, "No claims to import"));
        for key in ["mig-skim", "mig-rerun", "mig-accept"] {
            assert!(rt.find(key).is_some());
        }

        rt.update(|s, _| s.memory.preview_running = true);
        rt.frame(0.2);
        assert!(has_text(&rt, "Preparing migration preview..."));
        assert!(!has_text(&rt, "No claims to import"));

        rt.update(|s, _| {
            s.memory.preview_running = false;
            s.memory.preview = None;
        });
        rt.frame(0.2);
        assert!(has_text(
            &rt,
            "Reopen Memory to load the migration preview."
        ));
        assert!(!has_text(&rt, "No claims to import"));
    }

    #[test]
    fn memory_migration_failure_uses_the_shared_error_banner() {
        let root = tempfile::tempdir().unwrap();
        let store = MemoryStore::new(root.path().to_path_buf());
        let mut state = memory_page_state(true);
        state.theme_mode = sidenote::core::ThemeMode::Light;
        state.memory.migrated = false;
        state.memory.preview = Some(store.preview_migration().unwrap());
        assert!(!state.memory_done("migration", Err(io::ErrorKind::PermissionDenied.into())));
        let rt = render_memory_page(state, 1320.0);
        let elements = rt.elements();
        let banner = elements
            .iter()
            .find(|el| el.key.as_deref() == Some("memory-migration-error"))
            .unwrap();
        assert_eq!(banner.fill, theme::palette(false).warnbg);
        let message = rt.state.memory.errors.get("migration").unwrap();
        assert!(elements.iter().any(|el| el.text.as_ref() == Some(message)));
        assert!(rt.find("mig-rerun").is_some());
    }

    #[test]
    fn a_memory_strip_leaves_a_gap_and_no_strip_leaves_the_page_in_place() {
        let mut state = memory_page_state(true);
        state.memory.snapshot_loaded = true;
        let mut rt = render_memory_page(state, 1320.0);
        let top = page_rect(&rt, "memory-pane")[1];
        assert_eq!(page_rect(&rt, "memory-landing")[1], top);
        let settle = |rt: &mut Runtime<State>| {
            rt.settle_all();
            rt.frame(0.0);
        };

        rt.update(|s, _| s.memory.notice = Some("The example was not saved.".into()));
        settle(&mut rt);
        let [_, strip, _, height] = page_rect(&rt, "memory-notice");
        assert_eq!(strip, top);
        let page = page_rect(&rt, "memory-landing")[1];
        assert!((page - strip - height - 12.0).abs() < 0.1);

        rt.update(|s, _| {
            s.memory.notice = None;
            s.notice = Some("The example was not saved.".into());
        });
        settle(&mut rt);
        let [_, strip, _, height] = super::super::widgets::notice_bounds(&rt);
        assert_eq!(strip, top);
        let page = page_rect(&rt, "memory-landing")[1];
        assert!((page - strip - height - 12.0).abs() < 0.1);

        rt.update(|s, _| s.notice = None);
        settle(&mut rt);
        assert_eq!(page_rect(&rt, "memory-landing")[1], top);
    }

    #[test]
    fn memory_notice_keeps_scroll_position() {
        let mut state = memory_page_state(true);
        state.memory.snapshot_loaded = true;
        state.memory.tab = Tab::All;
        state.memory.layout_choice = layout::LayoutChoice::List;
        state.memory.records = (0..40)
            .map(|i| {
                synthetic_record(
                    &format!("rec-{i:02}"),
                    RecordType::Decision,
                    &format!("Harbor {i}"),
                )
            })
            .collect();
        let mut rt = render_memory_page(state, 1320.0);
        let settle = |rt: &mut Runtime<State>| {
            for _ in 0..4 {
                rt.frame(0.2);
            }
            rt.settle_all();
            rt.frame(0.0);
        };
        settle(&mut rt);

        rt.update(|_, tx| tx.scroll_to_instant("memory-scroll", 0.0, 240.0));
        settle(&mut rt);
        let scrolled = rt.scroll_offset_f64("memory-scroll").unwrap().1;
        assert!(scrolled > 0.0, "memory page did not scroll");

        rt.update(|s, _| s.memory.notice = Some("Synthetic memory notice.".into()));
        settle(&mut rt);
        assert!(
            rt.elements().iter().any(
                |e| !e.exiting && e.key.as_deref() == Some(super::super::widgets::PAGE_NOTICES)
            )
        );
        assert_eq!(
            rt.scroll_offset_f64("memory-scroll").unwrap().1,
            scrolled,
            "showing a notice reset memory scroll"
        );

        let (x, y) = rt
            .find("memory-notice-dismiss")
            .expect("memory-notice-dismiss");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.state.memory.notice.is_none());
        assert!(
            !rt.elements().iter().any(
                |e| !e.exiting && e.key.as_deref() == Some(super::super::widgets::PAGE_NOTICES)
            )
        );
        assert_eq!(
            rt.scroll_offset_f64("memory-scroll").unwrap().1,
            scrolled,
            "dismissing a notice reset memory scroll"
        );

        rt.update(|s, _| s.memory.result = Some("Synthetic memory result.".into()));
        settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some("memory-result"))
        );
        assert_eq!(
            rt.scroll_offset_f64("memory-scroll").unwrap().1,
            scrolled,
            "showing a result strip reset memory scroll"
        );

        let (x, y) = rt
            .find("memory-result-dismiss")
            .expect("memory-result-dismiss");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.state.memory.result.is_none());
        assert!(
            !rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some("memory-result"))
        );
        assert_eq!(
            rt.scroll_offset_f64("memory-scroll").unwrap().1,
            scrolled,
            "dismissing a result strip reset memory scroll"
        );
    }

    #[test]
    fn memory_draws_one_shared_divider_on_the_desktop_pane() {
        let mut state = memory_page_state(true);
        state.memory.tab = Tab::All;
        state.memory.records = vec![synthetic_record("sample", RecordType::Decision, "Workshop")];
        state.open_record("sample");
        let rt = render_memory_page(state, 1320.0);
        let [x, y, width, height] = page_rect(&rt, "memory-panel");
        assert_eq!(width, 372.0);
        let elements = rt.elements();
        let mut dividers = elements
            .iter()
            .filter(|el| el.key.as_deref() == Some("detail-pane-edge"));
        assert_eq!(dividers.next().unwrap().rect, [x, y, 1.0, height]);
        assert!(dividers.next().is_none());
    }

    #[test]
    fn memory_proposal_rows_follow_the_reading_column() {
        let heights = [
            (1320.0, true, true),
            (1400.0, true, true),
            (900.0, false, false),
        ]
        .map(|(width, sidebar_open, panel_open)| {
            let mut state = memory_page_state(true);
            state.sidebar_open.set(sidebar_open);
            state.memory.tab = Tab::All;
            state.memory.layout_choice = layout::LayoutChoice::List;
            state.memory.proposals = vec![sample_proposal()];
            if panel_open {
                state.open_record("sample");
            }
            let rt = render_memory_page(state, width);
            assert_eq!(rt.find("memory-panel").is_some(), panel_open);
            let frame = page_rect(&rt, "page-frame")[2];
            let gutters = if frame >= 780.0 { 64.0 } else { 32.0 };
            let layout_box = page_rect(&rt, "memory-layout");
            let search_box = page_rect(&rt, "mem-search");
            let controls_w = (search_box[0] + search_box[2]) - layout_box[0];
            let header = page_rect(&rt, "screen-header");
            let remaining = frame - gutters - controls_w - Space::X12;
            if remaining < Size::SEARCH_W {
                assert_eq!(header[2], frame - gutters);
                assert!(layout_box[1] >= header[1] + header[3] + Space::X12);
            } else {
                assert_eq!(header[2], remaining);
            }
            page_rect(&rt, "mprop-sample")[3]
        });
        assert_eq!(
            heights,
            [Size::MEMORY_ROW, Size::MEMORY_ROW, Size::MEMORY_ROW]
        );
        let mut narrow = memory_page_state(true);
        narrow.sidebar_open.set(false);
        narrow.memory.tab = Tab::All;
        narrow.memory.layout_choice = layout::LayoutChoice::List;
        narrow.memory.proposals = vec![sample_proposal()];
        assert_eq!(
            page_rect(&render_memory_page(narrow, 640.0), "mprop-sample")[3],
            Size::MEMORY_ROW
        );
    }

    #[test]
    fn memory_wraps_an_unbroken_source_meeting_title() {
        const MEETING_ID: &str = "synthetic-workshop";
        let title = "W".repeat(64);
        for (width, exact_w, min_lines) in [(360.0, Some(328.0), 4.0), (1320.0, None, 2.0)] {
            let mut state = memory_page_state(true);
            state.memory.meeting = Some(MEETING_ID.into());
            state.meetings = vec![sidenote::core::Meeting {
                source_device_id: None,
                folder: Default::default(),
                device: None,
                id: MEETING_ID.into(),
                title: title.clone(),
                diary_title: String::new(),
                summary: Default::default(),
                summary_raw: String::new(),
                draft_raw: String::new(),
                transcript_raw: String::new(),
                routed: None,
                routed_revision: String::new(),
                summary_language: None,
                interrupted: false,
                notes_freshness: Default::default(),
                notes: String::new(),
                lines: Default::default(),
                started: None,
                minutes: None,
                export_path: None,
                tags: Vec::new(),
                search: Default::default(),
            }];
            let rt = render_memory_page(state, width);
            let header = page_rect(&rt, "screen-header");
            let meta = page_rect(&rt, "memory-meeting");
            if let Some(column_width) = exact_w {
                assert_eq!(header[2], column_width);
                assert_eq!(meta[3], min_lines * roles::META.lh, "at {width}px");
            } else {
                let layout_box = page_rect(&rt, "memory-layout");
                assert_eq!(header[0] + header[2] + 12.0, layout_box[0]);
                assert!(meta[3] >= min_lines * roles::META.lh, "at {width}px");
            }
            assert!(meta[0] + meta[2] <= header[0] + header[2], "at {width}px");
        }
    }

    fn synthetic_record(id: &str, kind: RecordType, project: &str) -> MemoryRecord {
        serde_json::from_value(serde_json::json!({
            "id": id, "type": kind, "text": "Synthetic workshop reference", "project": project,
            "people": [], "sources": [], "first_seen": null, "last_confirmed": null,
            "status": "active", "basis": "source_supported", "supersedes": null,
            "updated_at": "2026-11-01T00:00:00Z", "source_fingerprint": "synthetic"
        }))
        .unwrap()
    }

    #[test]
    fn record_rows_render_question_settled_and_failed_states_with_one_tab_stop_each() {
        let mut question = synthetic_record("question", RecordType::Question, "Workshop");
        question.sources = ["[[demo]]", "[[sample]]"]
            .map(|reference| MemorySource::Meeting {
                reference: reference.into(),
            })
            .into();
        let mut retired = synthetic_record("retired", RecordType::Decision, "Workshop");
        retired.status = RecordStatus::Retired;
        let mut replaced = synthetic_record("replaced", RecordType::Question, "Workshop");
        replaced.status = RecordStatus::Superseded;
        let memory = MemState {
            cursor: Some(question.id.clone()),
            keyboard: true,
            errors: HashMap::from([(question.id.clone(), "The write failed.".into())]),
            records: vec![question, retired, replaced],
            ..Default::default()
        };
        let p = super::super::theme::palette(false);
        let view = |m: &MemState, _: &mut rune::Cx<MemState>| {
            let p = super::super::theme::palette(false);
            col()
                .w_full()
                .children(m.records.iter().map(|r| record_row(m, r, 390.0, false, p)))
        };
        let mut rt = rune::Runtime::new(memory, view, (390.0, 350.0), rune::Env::default());
        rt.frame(0.0);
        let nodes = rt.elements();
        for (key, glyph, fill, ink) in [
            ("mrow-question", "solar-question-circle", p.chip, p.ink),
            (
                "mrow-retired",
                "solar-check-circle",
                rune::Color::TRANSPARENT,
                p.faint,
            ),
            (
                "mrow-replaced",
                "solar-check-circle",
                rune::Color::TRANSPARENT,
                p.faint,
            ),
        ] {
            let row = nodes
                .iter()
                .find(|n| n.key.as_deref() == Some(key))
                .unwrap();
            let parts: Vec<_> = nodes
                .iter()
                .filter(|n| n.path.starts_with(&row.path))
                .collect();
            assert!(row.focusable);
            assert_eq!(row.fill, fill);
            assert_eq!(parts.iter().filter(|n| n.focusable).count(), 1);
            assert!(parts.iter().any(|n| n.trace_name == Some(glyph)));
            assert!(
                parts
                    .iter()
                    .any(|n| n.key.as_deref() == Some("title") && n.text_color == Some(ink))
            );
        }
        assert!(
            nodes
                .iter()
                .any(|n| n.text.as_deref() == Some("Workshop · Not confirmed · 2 sources"))
        );
        assert!(
            nodes
                .iter()
                .any(|n| n.text.as_deref() == Some("Not saved."))
        );
        assert!(
            nodes.iter().any(|n| n.key.as_deref() == Some("retry")
                && n.help.as_deref() == Some("The write failed."))
        );
    }

    #[test]
    fn memory_type_filter_survives_view_switches_and_accepted_excludes_proposals() {
        let mut memory = MemState {
            migrated: true,
            kind: Some(RecordType::Person),
            project: Some("Synthetic workshop".into()),
            records: vec![
                synthetic_record("person", RecordType::Person, "Synthetic workshop"),
                synthetic_record(
                    "other-project",
                    RecordType::Person,
                    "Other synthetic project",
                ),
                synthetic_record("decision", RecordType::Decision, "Synthetic workshop"),
            ],
            ..Default::default()
        };
        assert_eq!(memory.shown_ids(), ["person"]);
        memory.collapsed.push(RecordType::Person);
        assert!(memory.shown_ids().is_empty());
        assert_eq!(memory.sorted_records().len(), 1);
        memory.collapsed.clear();
        memory.kind = None;
        memory.project = None;
        assert_eq!(memory.shown_ids().len(), 3);

        let mut person = sample_proposal();
        person.proposal.id = "person-proposal".into();
        person.proposal.record_type = RecordType::Person;
        person.proposal.text = "Synthetic person proposal".into();
        memory.proposals = vec![sample_proposal(), person];
        let mut retired = synthetic_record("retired", RecordType::Decision, "Workshop");
        retired.status = RecordStatus::Retired;
        memory.records.push(retired);
        let root = tempfile::tempdir().unwrap();
        let mut state = memory_page_state(false);
        state.store.root = root.path().to_owned();
        state.memory = memory;
        let mut rt = render_memory_page(state, 1320.0);
        click_memory_key(&mut rt, "memory-layout");
        click_memory_key(&mut rt, "memory-filter");
        select_memory_item(&mut rt, "Decisions (2)");
        assert_eq!(rt.state.memory.kind, Some(RecordType::Decision));
        click_memory_key(&mut rt, "memory-view-Pending");
        assert_eq!(rt.state.memory.tab, Tab::Review);
        assert_eq!(rt.state.memory.shown_ids(), ["sample"]);
        assert!(has_text(
            &rt,
            "The synthetic workshop will use the library entrance."
        ));
        assert!(!has_text(&rt, "Synthetic person proposal"));
        let assert_reopens = |tab| {
            let prefs = sidenote::core::UiPrefs::load(root.path());
            assert_eq!(prefs.memory_pending, tab == Tab::Review);
            assert_eq!(prefs.memory_kind, Some(RecordType::Decision));
            let mut state = memory_page_state(false);
            state.store.root = root.path().to_owned();
            state.open_memory();
            let expected_tab = if tab == Tab::Review {
                Tab::Review
            } else {
                Tab::Accepted
            };
            assert_eq!(
                (state.memory.tab, state.memory.kind),
                (expected_tab, Some(RecordType::Decision))
            );
        };
        assert_reopens(Tab::Review);
        click_memory_key(&mut rt, "mprop-sample");
        assert!(rt.find("memory-panel").is_some());
        click_memory_key(&mut rt, "memory-view-Accepted");
        assert_eq!(rt.state.memory.shown_ids(), ["decision"]);
        assert!(rt.find("mprop-sample").is_none());
        assert!(rt.state.memory.cursor.is_none() && !rt.state.memory.panel);
        rt.update(|s, tx| {
            s.memory.cursor = Some("sample".into());
            s.memory.keyboard = true;
            assert!(!on_key(s, &Key::Enter.into(), tx) && !s.memory.panel);
        });
        assert_reopens(Tab::Accepted);
        click_memory_key(&mut rt, "memory-view-Pending");
        rt.update(|s, _| s.set_memory_view(Tab::All));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.memory.shown_ids(), ["sample", "decision"]);
        assert_reopens(Tab::All);
        rt.update(|s, _| {
            s.open_record("decision");
            s.memory_edit_start("decision");
            s.memory.edit = TextEdit::new("Synthetic draft");
        });
        click_memory_key(&mut rt, "memory-view-Pending");
        click_memory_key(&mut rt, "memory-layout");
        click_memory_key(&mut rt, "memory-filter");
        select_memory_item(&mut rt, "Retired and superseded");
        assert_eq!(rt.state.memory.tab, Tab::All);
        assert!(rt.state.memory.scope == Scope::Active);
        assert_eq!(rt.state.memory.edit.text, "Synthetic draft");
        assert!(rt.state.memory.editing && rt.find("memory-panel").is_some());
        assert_reopens(Tab::All);
        rt.update(|s, _| s.cancel_memory_edit());
        for (label, id) in [
            ("Active", "decision"),
            ("Not recently confirmed", "decision"),
            ("Retired and superseded", "retired"),
        ] {
            click_memory_key(&mut rt, "memory-view-Pending");
            click_memory_key(&mut rt, "memory-layout");
            click_memory_key(&mut rt, "memory-filter");
            assert_checked_state(&rt, None);
            select_memory_item(&mut rt, label);
            let ids = if label == "Active" {
                vec!["sample", id]
            } else {
                vec![id]
            };
            assert_eq!(rt.state.memory.shown_ids(), ids);
            let prefs = sidenote::core::UiPrefs::load(root.path());
            assert!(!prefs.memory_pending);
            assert_eq!(prefs.memory_kind, Some(RecordType::Decision));
            click_memory_key(&mut rt, "memory-layout");
            click_memory_key(&mut rt, "memory-filter");
            assert_checked_state(&rt, Some(label));
            click_memory_key(&mut rt, "memory-layout");
        }
        assert!(rt.find("memory-clear-state").is_some());
        click_memory_key(&mut rt, "memory-view-Pending");
        assert!(rt.find("memory-clear-state").is_none());
        assert!(rt.state.memory.scope == Scope::Retired);
        rt.update(|s, _| s.set_memory_view(Tab::All));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("memory-clear-state").is_some());
        assert_eq!(rt.state.memory.shown_ids(), ["retired"]);
    }

    #[test]
    fn memory_view_buttons_persist_all_and_pending_across_launches() {
        let root = tempfile::tempdir().unwrap();
        let launch = || {
            let mut state = memory_page_state(true);
            state.store.root = root.path().to_owned();
            state.open_memory();
            let mut conflict = sample_proposal();
            conflict.proposal.id = "conflict".into();
            conflict.proposal.op = ProposalOp::Supersede;
            state.memory.proposals = vec![sample_proposal(), conflict];
            render_memory_page(state, 1320.0)
        };
        let mut rt = launch();
        rt.update(|s, _| {
            s.go_home();
            s.check_open = true;
        });
        click_memory_key(&mut rt, "diary-memory-all");
        assert_eq!(rt.state.memory.tab, Tab::Review);
        press_memory_button(&mut rt, "memory-view-Pending");
        assert!(sidenote::core::UiPrefs::load(root.path()).memory_pending);
        assert_eq!(launch().state.memory.tab, Tab::Review);
        let mut other_window = sidenote::core::UiPrefs::load(root.path());
        other_window.memory_pending = false;
        other_window.save(root.path()).unwrap();
        press_memory_button(&mut rt, "memory-layout");
        press_memory_button(&mut rt, "memory-filter");
        select_memory_item(&mut rt, "Decisions (2)");
        let prefs = sidenote::core::UiPrefs::load(root.path());
        assert!(!prefs.memory_pending);
        assert_eq!(prefs.memory_kind, Some(RecordType::Decision));
        let mut rt = launch();
        press_memory_button(&mut rt, "memory-view-Pending");
        assert!(!has_text(&rt, "Auto · Deck") && !has_text(&rt, "Auto · List"));
        assert!(sidenote::core::UiPrefs::load(root.path()).memory_pending);
        assert_eq!(launch().state.memory.tab, Tab::Review);
        let mut rt = launch();
        rt.update(|s, _| s.set_memory_view(Tab::All));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("mprop-sample").is_some() && rt.find("memory-deck-card").is_none());
        press_memory_button(&mut rt, "memory-layout");
        assert!(rt.find("memory-layout-List").is_some());
        press_memory_button(&mut rt, "memory-layout-Matrix");
        assert!(rt.find("memory-matrix").is_some());
        press_memory_button(&mut rt, "memory-layout");
        press_memory_button(&mut rt, "memory-layout-List");
        assert!(rt.find("mprop-sample").is_some());
    }

    fn open_diary(rt: &mut Runtime<State>) {
        rt.update(|s, _| s.open_check());
        rt.frame(0.0);
        wait_memory(rt);
    }

    fn press_diary_day_link(rt: &mut Runtime<State>, at: &str, link: &str) {
        let date = parse_day(at).unwrap();
        press_memory_button(rt, &format!("diary-fold-{date}:outcomes"));
        press_memory_button(rt, &format!("diary-{link}-{date}"));
    }

    fn dated_proposal(id: &str, op: ProposalOp, at: &str) -> PendingProposal {
        let mut pending = sample_proposal();
        pending.proposal.id = id.into();
        pending.proposal.op = op;
        pending.created_at = at.into();
        pending
    }

    #[test]
    fn memory_view_buttons_leave_diary_filters_unsaved() {
        const AT: &str = "2026-11-01T12:00:00Z";
        let day = parse_day(AT).unwrap();
        for from_claim in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut file = migrated_snapshot().file.file;
            file.records = vec![synthetic_record("claim", RecordType::Decision, "Northwind")];
            file.events = vec![MemoryEvent {
                record_id: "claim".into(),
                operation: "accept_proposal".into(),
                at: AT.into(),
                proposal_id: None,
                undo: None,
                undone_at: None,
                decision: None,
            }];
            file.proposals = vec![dated_proposal("add", ProposalOp::Add, AT)];
            seed_memory(root.path(), &file);
            let before = sidenote::core::UiPrefs {
                memory_scope: "retired".into(),
                memory_project: Some("Contoso".into()),
                memory_meeting: Some("synthetic-meeting".into()),
                ..Default::default()
            };
            before.save(root.path()).unwrap();
            let saved = || {
                let prefs = sidenote::core::UiPrefs::load(root.path());
                (
                    prefs.memory_pending,
                    prefs.memory_scope,
                    prefs.memory_project,
                    prefs.memory_meeting,
                )
            };
            let expected = |pending, project: &str| {
                (
                    pending,
                    "retired".to_string(),
                    Some(project.to_string()),
                    Some("synthetic-meeting".to_string()),
                )
            };

            let mut rt = open_memory_fixture(root.path());
            assert_eq!(rt.state.memory.project.as_deref(), Some("Contoso"));
            open_diary(&mut rt);
            if from_claim {
                press_memory_button(&mut rt, &format!("diary-fold-{day}:outcomes"));
                press_memory_button(&mut rt, &format!("diary-memory-{day}-claim"));
                assert_eq!(rt.state.memory.scope, Scope::Active);
            } else {
                press_memory_button(&mut rt, "diary-memory-all");
            }
            wait_memory(&mut rt);
            assert!(rt.state.on_memory());
            assert!(rt.state.memory.project.is_none() && rt.state.memory.meeting.is_none());
            press_memory_button(&mut rt, "memory-view-Pending");
            assert_eq!(saved(), expected(true, "Contoso"));
            press_memory_button(&mut rt, "memory-view-Accepted");
            assert_eq!(saved(), expected(false, "Contoso"));
            press_memory_button(&mut rt, "memory-view-Pending");

            press_memory_button(&mut rt, "memory-layout");
            press_memory_button(&mut rt, "memory-filter");
            select_memory_item(&mut rt, "Northwind (1)");
            assert_eq!(saved(), expected(true, "Northwind"));

            let reopened = open_memory_fixture(root.path());
            let memory = &reopened.state.memory;
            assert_eq!((memory.tab, memory.scope), (Tab::Review, Scope::Retired));
            assert_eq!(memory.project.as_deref(), Some("Northwind"));
            assert_eq!(memory.meeting.as_deref(), Some("synthetic-meeting"));
        }
    }

    #[test]
    fn diary_day_link_picks_the_tab_from_that_day() {
        const REVIEW_DAY: &str = "2026-11-01T12:00:00Z";
        const PENDING_DAY: &str = "2026-11-03T12:00:00Z";
        const MIXED_DAY: &str = "2026-11-05T12:00:00Z";
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        file.proposals = vec![
            dated_proposal("review-only", ProposalOp::Supersede, REVIEW_DAY),
            dated_proposal("pending-only", ProposalOp::Add, PENDING_DAY),
            dated_proposal("mixed-review", ProposalOp::Supersede, MIXED_DAY),
            dated_proposal("mixed-pending", ProposalOp::Add, MIXED_DAY),
        ];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        for (at, tab, id) in [
            (REVIEW_DAY, Tab::Conflicts, "review-only"),
            (PENDING_DAY, Tab::Review, "pending-only"),
            (MIXED_DAY, Tab::Review, "mixed-pending"),
        ] {
            open_diary(&mut rt);
            press_diary_day_link(&mut rt, at, "proposals");
            assert_eq!(rt.state.memory.tab, tab, "{id} on arrival");
            wait_memory(&mut rt);
            assert_eq!(rt.state.memory.tab, tab, "{id} after the refresh");
            assert!(rt.state.memory.shown_ids().iter().any(|shown| shown == id));
        }
    }

    #[test]
    fn diary_link_picks_the_tab_again_until_the_person_chooses_one() {
        const REVIEW_DAY: &str = "2026-11-01T12:00:00Z";
        const PENDING_DAY: &str = "2026-11-03T12:00:00Z";
        for (day_link, rejected, chosen, arrival, landed) in [
            (false, "add", None, Tab::Review, Tab::Conflicts),
            (true, "review", None, Tab::Conflicts, Tab::Review),
            (
                false,
                "add",
                Some("memory-view-Pending"),
                Tab::Review,
                Tab::Review,
            ),
            (
                true,
                "review",
                Some("memory-view-Accepted"),
                Tab::Conflicts,
                Tab::Accepted,
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut file = migrated_snapshot().file.file;
            file.proposals = vec![
                dated_proposal("review", ProposalOp::Supersede, REVIEW_DAY),
                dated_proposal("add", ProposalOp::Add, PENDING_DAY),
            ];
            let store = seed_memory(root.path(), &file);
            let mut rt = open_memory_fixture(root.path());
            open_diary(&mut rt);
            store.reject_proposal(rejected).unwrap();
            let poll = rt.poll.take();
            if day_link {
                press_diary_day_link(&mut rt, REVIEW_DAY, "proposals");
            } else {
                press_memory_button(&mut rt, "diary-memory-all");
            }
            assert!(rt.state.memory.refresh_pending);
            assert_eq!(rt.state.memory.tab, arrival);
            if let Some(key) = chosen {
                press_memory_button(&mut rt, key);
            }
            rt.poll = poll;
            wait_memory(&mut rt);
            assert_eq!(rt.state.memory.proposals.len(), 1);
            assert_eq!(rt.state.memory.tab, landed, "{rejected} then {chosen:?}");
            if chosen.is_none() {
                assert_eq!(rt.state.memory.shown_ids().len(), 1);
            }
        }
    }

    #[test]
    fn accepted_deck_shows_remembered_facts_without_pending_empty_copy() {
        let mut state = memory_page_state(true);
        let mut accepted = synthetic_record("accepted-1", RecordType::Decision, "Workshop");
        accepted.text = Some("Synthetic accepted clinic rule".into());
        let mut pending = sample_proposal();
        pending.proposal.id = "pending-1".into();
        let mut snap = migrated_snapshot();
        snap.file.file.records = vec![accepted];
        snap.file.file.proposals = vec![pending];
        state.memory.apply_snapshot(snap);
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        state.memory.tab = Tab::Accepted;
        let mut rt = render_memory_page(state, 1320.0);
        assert_eq!(rt.state.memory.shown_ids(), ["accepted-1"]);
        assert!(rt.find("mrow-accepted-1").is_some() && rt.find("mprop-pending-1").is_none());
        assert!(has_text(&rt, "Synthetic accepted clinic rule"));
        assert!(
            !has_text(&rt, "No proposals match these filters")
                && !has_text(&rt, "pending proposals")
        );

        rt.update(|s, _| s.memory.kind = Some(RecordType::Story));
        rt.frame(0.0);
        assert!(
            rt.state.memory.shown_ids().is_empty()
                && has_text(&rt, "Nothing matches these filters")
        );
        assert!(!has_text(&rt, "pending proposals"));
    }

    #[test]
    fn deck_accept_rest_warm_refresh_and_selected_pill_shortcuts() {
        let root = tempfile::tempdir().unwrap();
        let p1 = noted_proposal("p-1", "", "First note proposal");
        let p1b = noted_proposal("p-1b", "", "Same note");
        let p2 = noted_proposal("p-2", "", "Second note proposal");
        let mut file = migrated_snapshot().file.file;
        file.proposals = vec![p1, p1b, p2];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        rt.update(|s, _| s.set_memory_layout(layout::LayoutChoice::Deck));
        rt.settle_all();
        rt.frame(0.0);
        let sheet = page_rect(&rt, "memory-deck-sheet-1");
        let accept_rest = page_rect(&rt, "memory-deck-accept-rest");
        assert!(accept_rest[1] >= sheet[1] + sheet[3]);
        assert!(
            (page_rect(&rt, "memory-layout")[1] - page_rect(&rt, "mem-search")[1]).abs() <= 4.0
        );
        assert_eq!(page_rect(&rt, "mem-search")[3], Size::CONTROL);

        let poll = rt.poll.take();
        rt.update(|s, _| s.refresh_memory(false));
        rt.frame(0.0);
        assert!(rt.state.memory.refresh_pending && !has_text(&rt, "Loading Memory..."));
        assert!(rt.find("memory-deck-card").is_some());
        rt.poll = poll;
        wait_memory(&mut rt);

        rt.update(|s, _| {
            s.memory.tab = Tab::Review;
            s.memory.panel = true;
            s.memory.cursor = Some("p-1".into());
        });
        rt.frame(0.0);
        memory_key(&mut rt, Key::Text("x".into()));
        wait_memory(&mut rt);
        assert_eq!(rt.state.memory.proposals.len(), 2);

        rt.update(|s, _| {
            s.set_memory_view(Tab::Review);
            s.set_memory_layout(layout::LayoutChoice::List);
            s.memory.cursor = Some("p-2".into());
            s.memory.panel = false;
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        memory_key(&mut rt, Key::Text("a".into()));
        memory_key(&mut rt, Key::Text("d".into()));
        wait_memory(&mut rt);
        assert_eq!(rt.state.memory.proposals.len(), 2);

        click_memory_key(&mut rt, "mprop-p-2");
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert_eq!(rt.state.memory.proposals.len(), 1);
        assert_eq!(rt.state.memory.records.len(), 1);
    }

    #[test]
    fn tab_then_j_or_click_and_enter_accepts_and_reject_button_rejects() {
        let root_a = tempfile::tempdir().unwrap();
        let mut p1 = sample_proposal();
        p1.proposal.id = "flow-1".into();
        p1.proposal.text = "Flow one.".into();
        let mut p2 = sample_proposal();
        p2.proposal.id = "flow-2".into();
        p2.proposal.text = "Flow two.".into();
        let mut file = migrated_snapshot().file.file;
        file.proposals = vec![p1.clone(), p2.clone()];
        seed_memory(root_a.path(), &file);

        let mut rt = open_memory_fixture(root_a.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        click_memory_key(&mut rt, "mprop-flow-1");
        press_memory_button(&mut rt, "memory-view-Pending");
        memory_key(&mut rt, Key::Text("j".into()));
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("flow-2"));
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "flow-2")
        );
        assert!(
            rt.state
                .memory
                .records
                .iter()
                .any(|r| r.id == "memory-flow-2")
        );

        let root_b = tempfile::tempdir().unwrap();
        let mut file_b = migrated_snapshot().file.file;
        file_b.proposals = vec![p1.clone(), p2.clone()];
        seed_memory(root_b.path(), &file_b);
        let mut rt = open_memory_fixture(root_b.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        click_memory_key(&mut rt, "mprop-flow-2");
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "flow-2")
        );
        assert!(
            rt.state
                .memory
                .records
                .iter()
                .any(|r| r.id == "memory-flow-2")
        );

        let root_c = tempfile::tempdir().unwrap();
        let mut file_c = migrated_snapshot().file.file;
        file_c.proposals = vec![p1, p2];
        seed_memory(root_c.path(), &file_c);
        let mut rt = open_memory_fixture(root_c.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        click_memory_key(&mut rt, "mprop-flow-1");
        rt.update(|_, tx| tx.focus("prop-reject", true));
        rt.frame(0.0);
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "flow-1")
        );
        assert!(rt.state.memory.records.is_empty());
    }

    #[test]
    fn kept_clears_saved_to_close_choice() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        assert!(sidenote::core::UiPrefs::load(root.path()).memory_pending);
        press_memory_button(&mut rt, "memory-view-Accepted");
        assert!(!sidenote::core::UiPrefs::load(root.path()).memory_pending);

        let mut empty_launch = memory_page_state(false);
        empty_launch.store.root = root.path().to_owned();
        empty_launch.open_memory();
        let mut empty_snap = migrated_snapshot();
        empty_snap.file.file.proposals.clear();
        empty_launch.memory.apply_snapshot(empty_snap);
        assert_eq!(empty_launch.memory.tab, Tab::Accepted);

        file.proposals = vec![sample_proposal()];
        let mut pending_launch = memory_page_state(false);
        pending_launch.store.root = root.path().to_owned();
        pending_launch.open_memory();
        let mut pending_snap = migrated_snapshot();
        pending_snap.file.file = file;
        pending_launch.memory.apply_snapshot(pending_snap);
        assert_eq!(pending_launch.memory.tab, Tab::Review);
    }

    #[test]
    fn deck_accept_button_accepts_pending_proposal_by_id() {
        let root = tempfile::tempdir().unwrap();
        let mut proposal = sample_proposal();
        proposal.proposal.id = "deck-sample".into();
        proposal.proposal.text = "Deck accept claim text.".into();
        let mut file = migrated_snapshot().file.file;
        file.proposals = vec![proposal];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        rt.update(|s, _| {
            s.set_memory_view(Tab::Review);
            s.set_memory_layout(layout::LayoutChoice::Deck);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("memory-deck-card").is_some());
        assert!(rt.find("memory-deck-Accept").is_some());
        press_memory_button(&mut rt, "memory-deck-Accept");
        wait_memory(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "deck-sample")
        );
        assert!(rt.state.memory.records.iter().any(|r| {
            r.id == "memory-deck-sample"
                && r.text.as_deref() == Some("Deck accept claim text.")
                && r.status == RecordStatus::Active
        }));
    }

    #[test]
    fn memory_frame_subtitle_filter_menu_and_radio_pills() {
        let mut state = memory_page_state(true);
        state.memory.records = vec![
            synthetic_record("decision-a", RecordType::Decision, "Workshop"),
            synthetic_record("decision-b", RecordType::Decision, "Other"),
            synthetic_record("person-a", RecordType::Person, "Workshop"),
        ];
        let mut conflict = sample_proposal();
        conflict.proposal.id = "conflict".into();
        conflict.proposal.op = ProposalOp::Supersede;
        conflict.proposal.target_id = Some("decision-a".into());
        state.memory.proposals = vec![sample_proposal(), conflict];
        let mut rt = render_memory_page(state, 1320.0);
        for (tab, subtitle) in [
            (Tab::Review, "1 to review \u{b7} 1 conflict \u{b7} 3 saved"),
            (Tab::Conflicts, "1 suggestion disagreeing with saved memory"),
            (Tab::All, "3 saved \u{b7} 1 to review \u{b7} 1 conflict"),
            (Tab::Accepted, "3 saved memories"),
        ] {
            rt.update(|s, _| s.memory.tab = tab);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            assert!(has_text(&rt, subtitle), "Missing {subtitle}");
        }
        rt.update(|s, _| {
            s.memory.tab = Tab::Accepted;
            s.memory.kind = Some(RecordType::Story);
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(has_text(
            &rt,
            "Facts, decisions, and context SideNote remembers from your meetings"
        ));
        rt.update(|s, _| {
            s.memory.tab = Tab::All;
            s.memory.kind = None;
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let group = elements
            .iter()
            .find(|el| el.role == "tablist" && el.label.as_deref() == Some("Memory sections"))
            .expect("Memory sections tablist");
        assert!(
            elements
                .iter()
                .filter(|el| el.role == "tab" && el.path.starts_with(group.path.as_str()))
                .count()
                == 2
        );
        assert!(
            elements
                .iter()
                .any(|el| el.key.as_deref() == Some("memory-view-Accepted") && el.item_selected)
        );
        rt.update(|_, tx| tx.focus("memory-view-Pending", true));
        rt.frame(0.0);
        memory_key(&mut rt, Key::Right);
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.focused && el.key.as_deref() == Some("memory-view-Accepted"))
        );
        memory_key(&mut rt, Key::Enter);
        assert_eq!(rt.state.memory.tab, Tab::Accepted);
        rt.update(|s, _| s.memory.tab = Tab::All);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        click_memory_key(&mut rt, "memory-layout");
        click_memory_key(&mut rt, "memory-filter");
        for section in ["Type", "State", "Project"] {
            assert!(has_text(&rt, section), "Missing section {section}");
        }
        select_memory_item(&mut rt, "Decisions (2)");
        assert_eq!(rt.state.memory.kind, Some(RecordType::Decision));
        click_memory_key(&mut rt, "memory-layout");
        click_memory_key(&mut rt, "memory-filter");
        select_memory_item(&mut rt, "Not recently confirmed");
        assert_eq!(rt.state.memory.scope, Scope::NeedsReview);
        click_memory_key(&mut rt, "memory-layout");
        click_memory_key(&mut rt, "memory-filter");
        select_memory_item(&mut rt, "Workshop (2)");
        assert_eq!(rt.state.memory.project.as_deref(), Some("Workshop"));
        assert!(!has_text(&rt, "Auto · Deck") && !has_text(&rt, "Auto · List"));
    }

    #[test]
    fn pending_deck_groups_waiting_proposals_by_note() {
        let mut state = memory_page_state(true);
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        state.memory.tab = Tab::Review;
        state.memory.proposals = [
            ("first", "First synthetic fact", "note-a@00:10"),
            ("second", "Second synthetic fact", "note-a@00:20"),
            ("other", "Other synthetic fact", "note-b"),
        ]
        .map(|(id, text, note)| {
            let mut pp = sample_proposal();
            pp.proposal.id = id.into();
            pp.proposal.text = text.into();
            pp.proposal.sources = vec![MemorySource::Meeting {
                reference: format!("[[{note}]]"),
            }];
            pp
        })
        .into();
        let rt = render_memory_page(state, 1320.0);
        for text in [
            "By meeting",
            "note-a",
            "2",
            "note-a  1 of 2",
            "First synthetic fact",
            "Decision",
            "Synthetic proposal.",
        ] {
            assert!(has_text(&rt, text), "Missing {text}");
        }
        let queue = page_rect(&rt, "memory-deck-queue");
        let card = page_rect(&rt, "memory-deck-card");
        let note_a = page_rect(&rt, "memory-deck-note-note-a");
        let note_b = page_rect(&rt, "memory-deck-note-note-b");
        assert_eq!((queue[2], card[2]), (244.0, 640.0));
        assert!(card[0] >= queue[0] + queue[2] + 12.0);
        assert!(note_a[1] < note_b[1]);
        assert!(deck_shows(&rt, "First synthetic fact"));
    }

    fn synthetic_meeting(id: &str, title: &str, started: &str) -> sidenote::core::Meeting {
        sidenote::core::Meeting {
            source_device_id: None,
            folder: Default::default(),
            device: None,
            id: id.into(),
            title: title.into(),
            diary_title: String::new(),
            summary: Default::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: String::new(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            interrupted: false,
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: Default::default(),
            started: DateTime::parse_from_rfc3339(started)
                .ok()
                .map(|at| at.with_timezone(&Local)),
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
        }
    }

    fn noted_proposal(id: &str, note: &str, text: &str) -> PendingProposal {
        let mut pp = sample_proposal();
        pp.proposal.id = id.into();
        pp.proposal.text = text.into();
        if !note.is_empty() {
            pp.proposal.sources = vec![MemorySource::Meeting {
                reference: format!("[[{note}]]"),
            }];
        }
        pp
    }

    #[test]
    fn pending_deck_orders_notes_by_date_and_keyboard_follows_the_queue() {
        let mut state = memory_page_state(true);
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        state.memory.tab = Tab::Review;
        state.meetings = vec![
            synthetic_meeting("note-old", "Old note", "2026-11-01T10:00:00Z"),
            synthetic_meeting("note-new", "New note", "2026-11-26T10:00:00Z"),
        ];
        state.memory.proposals = vec![
            noted_proposal("old-1", "note-old", "Old first"),
            noted_proposal("new-1", "note-new", "New first"),
            noted_proposal("old-2", "note-old", "Old second"),
            noted_proposal("new-2", "note-new", "New second"),
        ];
        let mut rt = render_memory_page(state, 1320.0);
        rt.on_key = Some(super::super::on_key);
        let new_row = page_rect(&rt, "memory-deck-note-note-new");
        let old_row = page_rect(&rt, "memory-deck-note-note-old");
        assert!(new_row[1] < old_row[1]);
        assert!(deck_shows(&rt, "New first"));
        assert!(has_text(&rt, "New note  1 of 2"));
        memory_key(&mut rt, Key::Text("j".into()));
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("new-2"));
        assert!(deck_shows(&rt, "New second"));
        assert!(has_text(&rt, "New note  2 of 2"));
        memory_key(&mut rt, Key::Text("j".into()));
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("old-1"));
        assert!(has_text(&rt, "Old note  1 of 2"));
        assert!(has_text(&rt, "Next up: 1 more from this note"));
        memory_key(&mut rt, Key::Text("k".into()));
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("new-2"));
    }

    #[test]
    fn review_deck_uses_choice_labels_and_warn_comparison() {
        let mut state = memory_page_state(true);
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        state.memory.tab = Tab::Conflicts;
        let mut remembered = synthetic_record("remembered", RecordType::Decision, "Workshop");
        remembered.text = Some("the old wording".into());
        state.memory.records = vec![remembered];
        let mut conflict = noted_proposal("conflict", "note-a", "the new wording");
        conflict.proposal.op = ProposalOp::Supersede;
        conflict.proposal.target_id = Some("remembered".into());
        conflict.proposal.target_updated_at = Some("2026-11-01T00:00:00Z".into());
        state.memory.proposals = vec![conflict];
        let rt = render_memory_page(state, 1320.0);
        for text in [
            "Keep current",
            "Use the new one",
            "Disagrees",
            "Saved: the old wording  →  New: the new wording",
        ] {
            assert!(deck_shows(&rt, text), "Missing {text}");
        }
        let row = rt
            .elements()
            .into_iter()
            .find(|el| el.key.as_deref() == Some("memory-deck-conflicts"))
            .expect("conflicts row");
        assert!(
            row.fill == super::super::theme::palette(false).sel
                || row.fill == super::super::theme::palette(true).sel
        );
    }

    #[test]
    fn deck_marks_an_untimed_source_unclear() {
        let mut state = memory_page_state(true);
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        state.memory.tab = Tab::Review;
        state.meetings = vec![synthetic_meeting(
            "note-a",
            "Note title",
            "2026-11-26T10:00:00Z",
        )];
        state.memory.proposals = vec![noted_proposal("sample", "note-a", "Untimed fact")];
        let rt = render_memory_page(state, 1320.0);
        assert!(deck_shows(&rt, "Unclear source"));
        assert!(deck_shows(&rt, "Note title · 26 Nov"));
    }

    #[test]
    fn deck_names_the_kb_revision_behind_a_suggestion() {
        let mut state = memory_page_state(true);
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        state.memory.tab = Tab::Review;
        let mut pp = noted_proposal("sample", "note-a", "Documented fact");
        pp.proposal.sources.push(MemorySource::Kb {
            path: "guides/plan.md".into(),
            revision: Some("0123456789abcdef".into()),
        });
        state.memory.proposals = vec![pp];
        let rt = render_memory_page(state, 1320.0);
        assert!(deck_shows(&rt, "KB revision 0123456"));
    }

    #[test]
    fn deck_sheet_count_follows_waiting_items() {
        for (items, first, second) in [(1, false, false), (2, true, false), (3, true, true)] {
            let mut state = memory_page_state(true);
            state.memory.layout_choice = layout::LayoutChoice::Deck;
            state.memory.tab = Tab::Review;
            state.memory.proposals = (0..items)
                .map(|n| noted_proposal(&format!("item-{n}"), "note-a", "Synthetic fact"))
                .collect();
            let rt = render_memory_page(state, 1320.0);
            assert_eq!(
                rt.find("memory-deck-sheet-1").is_some(),
                first,
                "{items} items"
            );
            assert_eq!(
                rt.find("memory-deck-sheet-2").is_some(),
                second,
                "{items} items"
            );
            if items == 3 {
                let card = page_rect(&rt, "memory-deck-card");
                let first_rect = page_rect(&rt, "memory-deck-sheet-1");
                let second_rect = page_rect(&rt, "memory-deck-sheet-2");
                assert_eq!(first_rect[1] + first_rect[3] - card[1] - card[3], 12.0);
                assert_eq!(second_rect[1] + second_rect[3] - card[1] - card[3], 24.0);
                assert_eq!(first_rect[0] - card[0], 16.0);
                assert_eq!(second_rect[0] - card[0], 32.0);
            }
        }
    }

    #[test]
    fn narrow_deck_stays_inside_the_page() {
        let mut state = memory_page_state(true);
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        state.memory.tab = Tab::Review;
        state.memory.proposals = vec![
            noted_proposal("sample", "note-a", "Narrow synthetic fact"),
            noted_proposal("other", "note-b", "Another narrow synthetic fact"),
        ];
        let rt = render_memory_page(state, 360.0);
        let card = page_rect(&rt, "memory-deck-card");
        let queue = page_rect(&rt, "memory-deck-queue");
        assert!(card[1] < queue[1]);
        for el in rt
            .elements()
            .iter()
            .filter(|el| el.path.split('/').any(|key| key.starts_with("memory-deck")))
        {
            assert!(el.rect[2] <= 360.0, "{} width {}", el.path, el.rect[2]);
            assert!(
                el.rect[0] >= 0.0 && el.rect[0] + el.rect[2] <= 360.0,
                "{}",
                el.path
            );
        }
    }

    fn pending_page() -> Runtime<State> {
        let mut state = memory_page_state(true);
        let mut other = sample_proposal();
        other.proposal.id = "other".into();
        other.proposal.text = "Alternate synthetic proposal".into();
        state.memory.tab = Tab::Review;
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        state.memory.proposals = vec![sample_proposal(), other];
        render_memory_page(state, 1320.0)
    }

    fn fixture_file(path: &Path, contents: impl AsRef<[u8]>) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn seed_memory(root: &Path, file: &MemoryFile) -> MemoryStore {
        fixture_file(
            &root.join("memory/records.json"),
            serde_json::to_vec(file).unwrap(),
        );
        MemoryStore::new(root.to_owned())
    }

    /// Waits for the workers' own results, so a slow machine cannot fail it.
    fn wait_memory(rt: &mut Runtime<State>) {
        wait_for_workers(rt);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn open_memory_fixture(root: &Path) -> Runtime<State> {
        let mut state = State::new_in(Some(core::StateStore::new(root.to_owned())), false);
        state.go_home();
        state.config.features.memory = true;
        state.config.features.daily_check = true;
        state.meetings = core::scan_catalog(root, &root.join("meetings"), &root.join("peers")).0;
        super::super::scene_sidebar(&mut state, true);
        super::super::scene_agents(&mut state, super::super::ALL_AGENTS);
        let mut rt = render_memory_page(state, 1320.0);
        rt.on_key = Some(super::super::on_key);
        rt.poll = Some(super::super::poll);
        click_memory_key(&mut rt, "view-memory");
        wait_memory(&mut rt);
        rt
    }

    #[test]
    fn fresh_memory_open_shows_the_first_proposal_without_deciding_it() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        file.proposals = vec![sample_proposal()];
        seed_memory(root.path(), &file);
        let rt = open_memory_fixture(root.path());
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("sample"));
        assert_eq!(rt.state.memory.proposals, file.proposals);
        assert_eq!(page_rect(&rt, "memory-panel")[2], 372.0);
        assert_eq!(page_rect(&rt, "mprop-sample")[2], 560.0);
        assert!(rt.find("prop-accept").is_some());
    }

    #[test]
    fn reopening_memory_with_a_warm_snapshot_renders_items_on_the_first_frame() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        file.records = vec![synthetic_record("sample", RecordType::Decision, "Workshop")];
        file.proposals = vec![sample_proposal()];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        press_memory_button(&mut rt, "memory-view-Accepted");
        assert!(rt.find("mrow-sample").is_some());
        click_memory_key(&mut rt, "nav-home");
        assert!(!rt.state.memory_open);
        rt.update(|s, _| s.open_memory());
        // Hold the worker result so the first frame is checked mid-refresh.
        let poll = rt.poll.take();
        rt.frame(0.0);
        assert!(rt.state.memory.refresh_pending);
        assert!(rt.find("mrow-sample").is_some());
        assert!(!has_text(&rt, "Loading Memory..."));
        rt.poll = poll;
        wait_memory(&mut rt);
        assert!(rt.find("mrow-sample").is_some());
        assert!(!has_text(&rt, "Loading Memory..."));
    }

    #[test]
    fn reopening_an_empty_memory_keeps_the_empty_state_while_refreshing() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        file.records = Vec::new();
        file.proposals = Vec::new();
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        assert!(has_text(&rt, "No memories saved yet"));
        click_memory_key(&mut rt, "nav-home");
        rt.update(|s, _| s.open_memory());
        let poll = rt.poll.take();
        rt.frame(0.0);
        assert!(rt.state.memory.refresh_pending);
        assert!(has_text(&rt, "No memories saved yet"));
        assert!(!has_text(&rt, "Loading Memory..."));
        rt.poll = poll;
        wait_memory(&mut rt);
        assert!(has_text(&rt, "No memories saved yet"));
    }

    fn type_proposal_comment(rt: &mut Runtime<State>, id: &str, text: &str) {
        if rt.state.memory.tab == Tab::Review && layout::shows_deck(&rt.state.memory) {
            press_memory_button(rt, "memory-deck-Edit");
            assert_eq!(rt.state.memory.comment_for.as_deref(), Some(id));
        } else {
            click_memory_key(rt, &format!("mprop-{id}"));
            press_memory_button(rt, &format!("memory-comment-{id}"));
        }
        click_memory_key(rt, "memory-comment-input");
        memory_key(rt, Key::Text(text.into()));
    }

    #[test]
    fn proposal_comment_blocks_view_and_decision_until_cancel_and_clears_on_refresh() {
        let root = tempfile::tempdir().unwrap();
        let ids = ["draft-a", "draft-b", "draft-c", "draft-d"];
        let mut file = migrated_snapshot().file.file;
        for id in ids {
            let mut proposal = sample_proposal();
            proposal.proposal.id = id.into();
            proposal.proposal.text = format!("Workshop plan {id}");
            file.proposals.push(proposal);
        }
        let store = seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        type_proposal_comment(&mut rt, ids[0], "Use the east entrance");
        memory_key(&mut rt, Key::Escape);
        assert!(!rt.state.memory.comment.focused);
        press_memory_button(&mut rt, "memory-view-Accepted");
        assert_eq!(rt.state.memory.tab, Tab::Review);
        assert_eq!(rt.state.memory.comment.text, "Use the east entrance");
        press_memory_button(&mut rt, "prop-accept");
        assert!(has_text(&rt, "Save or cancel your comment first"));
        let mut alerts = rt.elements().into_iter().filter(|el| el.role == "alert");
        assert!(alerts.any(|el| el.key.as_deref() == Some("memory-notice")));
        assert_eq!(store.list_pending_proposals().unwrap().len(), 4);
        press_memory_button(&mut rt, "memory-comment-cancel");
        press_memory_button(&mut rt, "prop-accept");
        wait_memory(&mut rt);
        assert_eq!(store.list_pending_proposals().unwrap().len(), 3);

        type_proposal_comment(&mut rt, ids[1], "A second draft");
        assert!(rt.state.memory.comment.focused);
        store.reject_proposal(ids[1]).unwrap();
        rt.update(|s, _| s.refresh_memory(false));
        wait_memory(&mut rt);
        assert!(rt.state.memory.comment_for.is_none() && !rt.state.memory.comment.focused);
        assert!(rt.state.memory.cursor.is_none());
        for (key, id) in [(Key::Down, ids[2]), (Key::Down, ids[3]), (Key::Up, ids[2])] {
            memory_key(&mut rt, key);
            assert_eq!(rt.state.memory.cursor.as_deref(), Some(id));
        }
    }

    #[test]
    fn diary_review_keeps_a_draft_beyond_the_first_five_cards() {
        let root = tempfile::tempdir().unwrap();
        let mut file = MemoryFile::default();
        for i in 0..6 {
            let mut proposal = sample_proposal();
            proposal.proposal.id = format!("arrangement-{i}");
            proposal.proposal.text = format!("Workshop arrangement {i}");
            file.proposals.push(proposal);
        }
        let store = seed_memory(root.path(), &file);
        let fingerprint = store.preview_migration().unwrap().source_fingerprint;
        fixture_file(
            &root.path().join("local/memory/migration-preview.json"),
            format!(r#"{{"version":1,"source_fingerprint":"{fingerprint}","runtime_ms":0}}"#),
        );
        let mut rt = open_memory_fixture(root.path());
        rt.update(|s, _| s.open_check());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        click_memory_key(&mut rt, "diary-proposal-0");
        wait_memory(&mut rt);
        assert!(!rt.state.memory.migrated && rt.find("memory-panel").is_none());
        press_memory_button(&mut rt, "memory-comment-arrangement-0");
        assert!(rt.find("memory-comment-input").is_some());
        press_memory_button(&mut rt, "memory-comment-cancel");
        assert!(rt.find("memory-need-arrangement-5").is_some());

        click_memory_key(&mut rt, "mem-search");
        memory_key(&mut rt, Key::Text("arrangement 5".into()));
        press_memory_button(&mut rt, "memory-comment-arrangement-5");
        click_memory_key(&mut rt, "memory-comment-input");
        memory_key(&mut rt, Key::Text("Keep the late arrival note".into()));
        rt.update(|s, _| s.open_check());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        click_memory_key(&mut rt, "diary-memory-all");
        wait_memory(&mut rt);
        assert!(rt.state.memory.search.text.is_empty());
        assert!(rt.find("memory-comment-input").is_some());
        assert_eq!(rt.state.memory.comment.text, "Keep the late arrival note");
    }

    #[test]
    fn proposal_comment_stays_reachable_after_sidebar_home() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        file.proposals.push(sample_proposal());
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        force_list(&mut rt);
        type_proposal_comment(&mut rt, "sample", "Keep the south entrance");
        click_memory_key(&mut rt, "nav-home");
        assert!(rt.state.page() == super::super::nav::Page::Home);
        click_memory_key(&mut rt, "view-memory");
        wait_memory(&mut rt);
        assert!(rt.find("memory-comment-input").is_some());
        assert_eq!(rt.state.memory.comment.text, "Keep the south entrance");
    }

    #[test]
    fn proposal_pane_shows_current_claim_and_both_meeting_links() {
        const CURRENT: &str = "The saved wording from meeting A.";
        const ORIGINAL: &str = "The first suggestion from meeting B.";
        const REVISED: &str = "The revised suggestion from meeting B.";
        const A: &str = "1883040000000-1";
        const B: &str = "1883040001000-1";
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for (id, title) in [(A, "Meeting A"), (B, "Meeting B")] {
            fixture_file(
                &root.join("meetings").join(id).join("english-summary.json"),
                serde_json::json!({"title": title}).to_string(),
            );
            let receipt = format!("local/recording-guard/{id}.json");
            fixture_file(&root.join(receipt), r#"{"short":false,"kept":true}"#);
        }
        let source = |id| MemorySource::Meeting {
            reference: format!("[[{id}]]"),
        };
        let mut claim = synthetic_record("guard-current-claim", RecordType::Decision, "Workshop");
        claim.text = Some(CURRENT.into());
        claim.sources = vec![source(A)];
        let mut file = migrated_snapshot().file.file;
        for (id, op) in [
            ("plain", ProposalOp::Supersede),
            ("revised", ProposalOp::Supersede),
            ("confirm", ProposalOp::Confirm),
            ("retire", ProposalOp::Retire),
        ] {
            let mut pending = sample_proposal();
            pending.proposal.id = format!("guard-source-{id}");
            pending.proposal.op = op;
            pending.proposal.target_id = Some(claim.id.clone());
            pending.proposal.target_updated_at = Some(claim.updated_at.clone());
            pending.proposal.text = ORIGINAL.into();
            pending.proposal.sources = vec![source(B)];
            pending.comment = (id == "revised").then(|| "Keep the timing clear".into());
            file.proposals.push(pending);
        }
        file.records.push(claim);
        let store = seed_memory(root, &file);
        let request = file.proposals[1].revision_request().unwrap();
        assert!(store.save_revision(&request, REVISED).unwrap());
        let mut rt = open_memory_fixture(root);
        force_list(&mut rt);
        let in_pane = |el: &rune::ElementInfo| {
            !el.exiting && el.path.split('/').any(|key| key == "memory-panel")
        };
        let pane_has_text = |rt: &Runtime<State>, text: &str| {
            rt.elements()
                .iter()
                .any(|el| in_pane(el) && el.text.as_deref() == Some(text))
        };
        for id in ["plain", "revised", "confirm", "retire"] {
            click_memory_key(&mut rt, &format!("mprop-guard-source-{id}"));
            assert!(pane_has_text(&rt, CURRENT));
            let links: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|el| in_pane(el) && el.focusable)
                .filter_map(|el| el.label)
                .filter(|label| label.starts_with("Open the meeting:"))
                .collect();
            assert_eq!(
                links,
                ["Open the meeting: Meeting A", "Open the meeting: Meeting B"]
            );
            if id == "revised" {
                assert!(pane_has_text(&rt, REVISED));
                assert!(pane_has_text(&rt, ORIGINAL));
                press_memory_button(&mut rt, "memory-earlier-guard-source-revised");
                assert!(pane_has_text(&rt, CURRENT) && pane_has_text(&rt, ORIGINAL));
            }
        }
    }

    #[test]
    fn memory_search_hides_the_filtered_proposal_and_its_actions() {
        let mut rt = pending_page();
        rt.on_key = Some(super::super::on_key);
        memory_key(&mut rt, Key::Down);
        assert!(deck_shows(&rt, "Alternate synthetic proposal"));
        memory_key(&mut rt, Key::Enter);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("other"));
        assert!(rt.find("prop-accept").is_some() && rt.find("prop-reject").is_some());
        click_memory_key(&mut rt, "mem-search");
        memory_key(&mut rt, Key::Text("library".into()));
        assert!(deck_shows(
            &rt,
            "The synthetic workshop will use the library entrance."
        ));
        assert!(!deck_shows(&rt, "Alternate synthetic proposal"));
        assert!(rt.find("prop-accept").is_none() && rt.find("prop-reject").is_none());
    }

    #[test]
    fn pending_type_counts_empty_copy_and_keyboard_use_the_filtered_queue() {
        let source = MemorySource::Meeting {
            reference: "[[synthetic-workshop]]".into(),
        };
        let mut decision = sample_proposal();
        decision.proposal.sources.push(source);
        let mut person = decision.clone();
        person.proposal.id = "people-proposal".into();
        person.proposal.text = "Sam coordinates the synthetic workshop.".into();
        person.proposal.record_type = RecordType::Person;
        let mut excluded = person.clone();
        excluded.proposal.id = "other-meeting".into();
        excluded.proposal.sources.clear();
        let root = tempfile::tempdir().unwrap();
        let mut state = memory_page_state(true);
        state.store.root = root.path().to_owned();
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        state.memory.tab = Tab::Review;
        state.memory.snapshot_loaded = true;
        state.memory.meeting = Some("synthetic-workshop".into());
        state.memory.proposals = vec![person, decision, excluded];
        let mut rt = render_memory_page(state, 1320.0);
        rt.update(|s, tx| {
            assert!(on_key(s, &Key::Down.into(), tx));
        });
        // Review shows the deck, whose first card is already on screen, so Down moves to the next.
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("sample"));
        rt.update(|s, tx| {
            assert!(on_key(s, &Key::Up.into(), tx));
        });
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("people-proposal"));
        click_memory_key(&mut rt, "memory-layout");
        click_memory_key(&mut rt, "memory-filter");
        assert!(has_text(&rt, "People (1)") && has_text(&rt, "All types (2)"));
        select_memory_item(&mut rt, "Decisions (1)");
        assert!(rt.state.memory.cursor.is_none() && !rt.state.memory.keyboard);
        rt.update(|s, tx| {
            s.memory.cursor = Some("people-proposal".into());
            s.memory.keyboard = true;
            assert!(!on_key(s, &Key::Enter.into(), tx));
            assert!(!s.memory.panel);
            assert!(on_key(s, &Key::Down.into(), tx));
        });
        rt.frame(0.0);
        rt.update(|s, tx| {
            assert!(on_key(s, &Key::Enter.into(), tx));
        });
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("sample"));
        assert!(rt.state.memory.panel);
        rt.update(|s, _| {
            s.close_record();
            s.memory.replace_entries(MemoryFile {
                proposals: s
                    .memory
                    .proposals
                    .iter()
                    .filter(|pp| pp.proposal.id != "sample")
                    .cloned()
                    .collect(),
                ..Default::default()
            });
        });
        rt.frame(0.0);
        assert!(has_text(&rt, "No suggestions match these filters"));
        assert!(!has_text(&rt, "All caught up"));
        click_memory_key(&mut rt, "memory-clear-type");
        assert_eq!(rt.state.memory.shown_ids(), ["people-proposal"]);
        assert!(rt.find("memory-deck-card").is_some());
        assert!(deck_shows(&rt, "Sam coordinates the synthetic workshop."));
        rt.update(|s, _| {
            s.memory.replace_entries(MemoryFile::default());
        });
        rt.frame(0.0);
        assert!(has_text(&rt, "All caught up"));
    }

    #[test]
    fn meeting_filter_matches_whole_references_and_timestamps_only() {
        let m = MemState {
            meeting: Some("123-1".into()),
            ..Default::default()
        };
        for reference in ["[[123-1]]", "[[123-1@02:10]]"] {
            assert!(m.matches_meeting(&[MemorySource::Meeting {
                reference: reference.into()
            }]));
        }
        for reference in ["[[123-10]]", "[[123-10@02:10]]", "[[other]]"] {
            assert!(!m.matches_meeting(&[MemorySource::Meeting {
                reference: reference.into()
            }]));
        }
        assert!(!m.matches_meeting(&[]));
        assert!(MemState::default().matches_meeting(&[]));
    }

    fn snapshot(mutation_generation: u64, legacy: &str) -> Snapshot {
        Snapshot {
            settled: vec![],
            mutation_generation,
            projects: Default::default(),
            teams: Default::default(),
            file: Default::default(),
            preview: None,
            legacy: legacy.into(),
        }
    }

    #[test]
    fn coalesces_requests_and_keeps_full_reconciliation_queued() {
        let mut m = MemState {
            legacy: "previous".into(),
            notice: Some("Reload memory to see current assignments.".into()),
            ..Default::default()
        };
        assert_eq!(m.begin_refresh(false), Some(1));
        assert!(m.notice.is_none());
        for full in [false, true, false, true, false] {
            assert_eq!(m.begin_refresh(full), None);
        }
        assert_eq!(m.refresh_generation, 1);
        assert_eq!(m.refresh_again, Some(true));
        assert_eq!(m.legacy, "previous");
        assert_eq!(m.finish_refresh(1, 7, Ok(snapshot(7, "old"))), Some(true));
        assert_eq!(m.legacy, "previous");
        assert!(!m.refresh_pending);
        assert_eq!(m.begin_refresh(true), Some(2));
        assert_eq!(m.finish_refresh(2, 7, Ok(snapshot(7, "latest"))), None);
        assert_eq!(m.legacy, "latest");
        assert!(!m.refresh_pending);
        assert_eq!(m.refresh_again, None);
    }

    #[test]
    fn rejects_old_request_and_mutation_results_without_losing_a_draft() {
        let mut m = MemState {
            legacy: "previous".into(),
            editing: true,
            panel: true,
            cursor: Some("claim".into()),
            edit: TextEdit::new("my draft"),
            ..Default::default()
        };
        assert_eq!(m.begin_refresh(true), Some(1));
        assert_eq!(
            m.finish_refresh(1, 8, Ok(snapshot(7, "stale"))),
            Some(false)
        );
        assert_eq!(m.legacy, "previous");
        assert_eq!(m.begin_refresh(false), Some(2));
        assert_eq!(m.finish_refresh(1, 8, Err("old error".into())), None);
        assert!(m.refresh_pending);
        assert!(m.refresh_error.is_none());
        assert_eq!(m.finish_refresh(2, 8, Ok(snapshot(8, "latest"))), None);
        assert_eq!(m.legacy, "latest");
        assert!(m.editing && m.panel);
        assert_eq!(m.cursor.as_deref(), Some("claim"));
        assert_eq!(m.edit.text, "my draft");
    }

    #[test]
    fn failure_keeps_the_snapshot_and_allows_retry() {
        let mut m = MemState {
            legacy: "previous".into(),
            ..Default::default()
        };
        assert_eq!(m.begin_refresh(true), Some(1));
        assert_eq!(
            m.finish_refresh(1, 7, Err("Could not update Memory.".into())),
            None
        );
        assert!(!m.refresh_pending);
        assert_eq!(m.legacy, "previous");
        assert_eq!(m.refresh_error.as_deref(), Some("Could not update Memory."));
        assert_eq!(m.begin_refresh(false), Some(2));
        assert!(m.refresh_error.is_none());
        assert_eq!(m.begin_refresh(true), None);
        assert_eq!(m.finish_refresh(2, 7, Err("Stopped".into())), Some(true));
        assert_eq!(m.legacy, "previous");
    }

    #[test]
    fn selected_person_resolves_through_new_team_aliases() {
        let mut snap = migrated_snapshot();
        snap.teams.teams.push(sidenote::core::Team {
            id: "t".into(),
            name: "Team".into(),
            members: vec!["Alex Chen".into()],
            aliases: [("Alex".to_string(), "Alex Chen".to_string())]
                .into_iter()
                .collect(),
        });
        let mut state = memory_page_state(true);
        state.memory.person = Some("Alex".into());
        state.memory.apply_snapshot(snap);
        assert_eq!(state.memory.person.as_deref(), Some("Alex Chen"));
        assert!(state.memory.person_matches(&["Alex".into()]));
        assert!(state.memory.person_matches(&["Alex Chen".into()]));
    }

    #[test]
    fn selected_person_resolves_through_knowledge_base_aliases() {
        let config = sidenote::core::Config::default();
        let roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Avery Reed | Lead | Avery R / Avery |
| Avery Patel | Eng | Avery |
";
        let mut snap = migrated_snapshot();
        let mut alias_record = synthetic_record("saved", RecordType::Decision, "note-a");
        alias_record.people = vec!["Avery R".into()];
        let mut full_record = synthetic_record("full", RecordType::Decision, "note-a");
        full_record.people = vec!["Avery Reed".into()];
        let mut ambiguous_record = synthetic_record("ambiguous", RecordType::Decision, "note-a");
        ambiguous_record.people = vec!["Avery".into()];
        snap.file.file.records = vec![alias_record, full_record, ambiguous_record];

        let mut state = memory_page_state(true);
        state.memory.person = Some("Avery R".into());
        state
            .memory
            .set_affiliations(sidenote::core::people::Affiliations::with_roster(
                &config, roster,
            ));
        state.memory.apply_snapshot(snap);

        assert_eq!(state.memory.person.as_deref(), Some("Avery Reed"));
        assert!(state.memory.person_matches(&["Avery R".into()]));
        assert!(state.memory.person_matches(&["Avery Reed".into()]));
        assert!(!state.memory.person_matches(&["Avery".into()]));
        assert_eq!(state.memory.records[0].people, vec!["Avery R".to_string()]);
        assert_eq!(
            state.memory.records[1].people,
            vec!["Avery Reed".to_string()]
        );
        assert_eq!(state.memory.records[2].people, vec!["Avery".to_string()]);

        state.memory.person = Some("Avery R".into());
        assert!(state.memory.person_matches(&["Avery Reed".into()]));
        assert!(state.memory.person_matches(&["Avery R".into()]));
        assert!(!state.memory.person_matches(&["Avery".into()]));
    }

    #[test]
    fn a_roster_change_drops_an_open_bulk_question() {
        let mut memory = MemState {
            bulk_ask: Some(bulk::Request {
                accept: false,
                items: vec![],
                label: "Avery R".into(),
                staying: 0,
                from_key: false,
            }),
            ..Default::default()
        };
        memory.set_affiliations(Default::default());
        assert!(memory.bulk_ask.is_none());
    }

    #[test]
    fn reading_memory_does_not_migrate_settings() {
        let root = tempfile::tempdir().unwrap();
        let store = MemoryStore::new(root.path().to_path_buf());
        Snapshot::read(&store, true).unwrap();
        assert!(!root.path().join("config.json").exists());
    }

    #[test]
    fn local_team_alias_wins_over_knowledge_base() {
        let config = sidenote::core::Config::default();
        let roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Avery Reed | Lead | Avery R |
";
        let mut snap = migrated_snapshot();
        snap.teams.teams.push(sidenote::core::Team {
            id: "t".into(),
            name: "Team".into(),
            members: vec!["Avery Local".into()],
            aliases: [("Avery R".to_string(), "Avery Local".to_string())]
                .into_iter()
                .collect(),
        });
        let mut state = memory_page_state(true);
        state.memory.person = Some("Avery R".into());
        state
            .memory
            .set_affiliations(sidenote::core::people::Affiliations::with_roster(
                &config, roster,
            ));
        state.memory.apply_snapshot(snap);

        assert_eq!(state.memory.person.as_deref(), Some("Avery Local"));
        assert!(state.memory.person_matches(&["Avery R".into()]));
        assert!(state.memory.person_matches(&["Avery Local".into()]));
        assert!(!state.memory.person_matches(&["Avery Reed".into()]));
    }

    #[test]
    fn ledger_deck_fallback_uses_deck_navigation() {
        let mut state = memory_page_state(true);
        state.memory.layout_choice = layout::LayoutChoice::Ledger;
        state.memory.tab = Tab::Review;
        let mut first_raw = sample_proposal();
        first_raw.proposal.id = "b".into();
        first_raw.proposal.people.clear();
        first_raw.proposal.sources = vec![MemorySource::Meeting {
            reference: "[[note-b]]".into(),
        }];
        let mut second_raw = sample_proposal();
        second_raw.proposal.id = "a".into();
        second_raw.proposal.people.clear();
        second_raw.proposal.sources = vec![MemorySource::Meeting {
            reference: "[[note-a]]".into(),
        }];
        state.memory.proposals = vec![first_raw, second_raw];
        assert!(layout::shows_deck(&state.memory));
        assert_eq!(state.memory.shown_ids_in(&state.meetings), vec!["a", "b"]);
        let mut rt = render_memory_page(state, 1320.0);
        rt.on_key = Some(super::super::on_key);
        assert!(rt.find("memory-deck-card").is_some());
        memory_key(&mut rt, Key::Down);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("b"));
    }

    #[test]
    fn bulk_bar_renders_below_list_column() {
        let mut state = memory_page_state(true);
        state.memory.bulk_ask = Some(bulk::Request {
            accept: true,
            items: vec![sample_proposal()],
            label: "Standup".into(),
            staying: 0,
            from_key: true,
        });
        let rt = render_memory_page(state, 1000.0);
        assert!(page_rect(&rt, "memory-bulk-confirm")[1] > page_rect(&rt, "memory-landing")[1]);
    }

    #[test]
    fn proposal_row_shows_revised_text_and_defers_inline_accept_for_rewrites_and_conflicts() {
        const ORIGINAL: &str = "Original suggested wording.";
        const REVISED: &str = "Revised wording from comment.";
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        let mut plain = sample_proposal();
        plain.proposal.id = "plain-add".into();
        plain.proposal.text = "Straightforward new memory.".into();

        let mut revised = sample_proposal();
        revised.proposal.id = "rewritten-add".into();
        revised.proposal.text = ORIGINAL.into();
        revised.comment = Some("Make it clearer".into());

        let mut conflict = sample_proposal();
        conflict.proposal.id = "supersede-conflict".into();
        conflict.proposal.op = ProposalOp::Supersede;
        conflict.proposal.text = "Conflicting update wording.".into();

        let mut file = migrated_snapshot().file.file;
        file.proposals = vec![plain, revised.clone(), conflict];
        let store = seed_memory(root, &file);
        let request = revised.revision_request().unwrap();
        assert!(store.save_revision(&request, REVISED).unwrap());

        let mut rt = open_memory_fixture(root);
        force_list(&mut rt);

        assert!(rt.find("mprop-accept-plain-add").is_none());
        assert!(rt.find("mprop-reject-plain-add").is_none());
        assert!(rt.find("mprop-plain-add").is_some());
        assert!(has_text(&rt, REVISED));
        assert!(!has_text(&rt, ORIGINAL));
        assert!(rt.find("mprop-accept-rewritten-add").is_none());
        assert!(rt.find("mprop-accept-supersede-conflict").is_none());
    }

    #[test]
    fn to_close_includes_conflicts_without_review_cards_button() {
        let mut state = memory_page_state(true);
        state.memory.tab = Tab::Review;
        let mut c1 = sample_proposal();
        c1.proposal.id = "c-1".into();
        c1.proposal.op = ProposalOp::Supersede;
        let mut c2 = sample_proposal();
        c2.proposal.id = "c-2".into();
        c2.proposal.op = ProposalOp::Supersede;
        state.memory.proposals = vec![c1, c2];
        let rt = render_memory_page(state, 1320.0);
        assert!(rt.find("memory-review-cards").is_none());
        assert!(rt.find("mprop-c-1").is_some());
        assert!(rt.find("mprop-c-2").is_some());
        assert_eq!(rt.state.memory.layout(), layout::EffectiveLayout::List);
    }

    #[test]
    fn inbox_keys_navigate_pick_accept_reject_undo() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut file = migrated_snapshot().file.file;
        let target = synthetic_record("inbox-target", RecordType::Decision, "Workshop");
        file.records.push(target.clone());
        let mut p1 = sample_proposal();
        p1.proposal.id = "inbox-1".into();
        p1.proposal.text = "First inbox decision.".into();
        let mut p2 = sample_proposal();
        p2.proposal.id = "inbox-2".into();
        p2.proposal.text = "Second inbox decision.".into();
        let mut p3 = sample_proposal();
        p3.proposal.id = "inbox-3".into();
        p3.proposal.text = "Third inbox decision.".into();
        p3.proposal.op = ProposalOp::Supersede;
        p3.proposal.target_id = Some(target.id.clone());
        p3.proposal.target_updated_at = Some(target.updated_at.clone());
        file.proposals = vec![p1, p2, p3];
        let _store = seed_memory(root, &file);

        let mut rt = open_memory_fixture(root);
        rt.update(|s, _| {
            s.memory.tab = Tab::Review;
            s.memory.panel = true;
            s.memory.cursor = Some("inbox-1".into());
            s.memory.keyboard = true;
        });
        rt.settle_all();
        rt.frame(0.0);

        memory_key(&mut rt, Key::Text("j".into()));
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("inbox-2"));
        memory_key(&mut rt, Key::Text("k".into()));
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("inbox-1"));

        memory_key(&mut rt, Key::Enter);
        wait_for_workers(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "inbox-1")
        );

        memory_key(&mut rt, Key::Text("z".into()));
        wait_for_workers(&mut rt);
        assert!(
            rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "inbox-1")
        );

        rt.update(|s, _| {
            s.memory.cursor = Some("inbox-3".into());
            s.memory.panel = true;
            s.memory.inbox_choice = None;
        });
        rt.frame(0.0);
        memory_key(&mut rt, Key::Text("2".into()));
        assert_eq!(
            rt.state.memory.inbox_choice.as_ref(),
            Some(&("inbox-3".into(), 1))
        );
        memory_key(&mut rt, Key::Text("1".into()));
        assert_eq!(
            rt.state.memory.inbox_choice.as_ref(),
            Some(&("inbox-3".into(), 0))
        );

        memory_key(&mut rt, Key::Text("x".into()));
        wait_for_workers(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "inbox-3")
        );
        assert_eq!(rt.state.memory.set_aside, 1);
        memory_key(&mut rt, Key::Text("z".into()));
        wait_for_workers(&mut rt);
        assert_eq!(rt.state.memory.set_aside, 0);
    }

    #[test]
    fn x_on_kept_tab_does_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut file = migrated_snapshot().file.file;
        let mut p1 = sample_proposal();
        p1.proposal.id = "hidden-kept".into();
        file.proposals = vec![p1];
        let _store = seed_memory(root, &file);

        let mut rt = open_memory_fixture(root);
        rt.update(|s, _| {
            s.memory.tab = Tab::Accepted;
            s.memory.panel = true;
            s.memory.cursor = Some("hidden-kept".into());
            s.memory.keyboard = true;
        });
        rt.settle_all();
        rt.frame(0.0);

        memory_key(&mut rt, Key::Text("x".into()));
        wait_for_workers(&mut rt);
        assert!(
            rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "hidden-kept")
        );
    }

    #[test]
    fn x_on_filtered_out_proposal_does_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut file = migrated_snapshot().file.file;
        let mut p1 = sample_proposal();
        p1.proposal.id = "filtered-out".into();
        p1.proposal.record_type = RecordType::Person;
        file.proposals = vec![p1];
        let _store = seed_memory(root, &file);

        let mut rt = open_memory_fixture(root);
        rt.update(|s, _| {
            s.memory.tab = Tab::Review;
            s.memory.kind = Some(RecordType::Decision);
            s.memory.panel = true;
            s.memory.cursor = Some("filtered-out".into());
            s.memory.keyboard = true;
        });
        rt.settle_all();
        rt.frame(0.0);

        memory_key(&mut rt, Key::Text("x".into()));
        wait_for_workers(&mut rt);
        assert!(
            rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "filtered-out")
        );
    }

    #[test]
    fn enter_with_panel_closed_opens_only() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut file = migrated_snapshot().file.file;
        let mut p1 = sample_proposal();
        p1.proposal.id = "open-only".into();
        file.proposals = vec![p1];
        let _store = seed_memory(root, &file);

        let mut rt = open_memory_fixture(root);
        rt.update(|s, _| {
            s.memory.tab = Tab::Review;
            s.memory.panel = false;
        });
        rt.settle_all();
        rt.frame(0.0);

        memory_key(&mut rt, Key::Down);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("open-only"));
        memory_key(&mut rt, Key::Enter);
        wait_for_workers(&mut rt);
        assert!(rt.state.memory.panel);
        assert!(
            rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "open-only")
        );
    }

    #[test]
    fn picking_two_on_one_proposal_does_not_carry_to_next_click() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut file = migrated_snapshot().file.file;
        let rec_a = synthetic_record("rec-a", RecordType::Decision, "Workshop");
        let second_record = MemoryRecord {
            id: "rec-b".into(),
            text: Some("Original claim B.".into()),
            ..rec_a.clone()
        };
        file.records = vec![rec_a.clone(), second_record.clone()];
        let mut a = sample_proposal();
        a.proposal.id = "prop-a".into();
        a.proposal.op = ProposalOp::Supersede;
        a.proposal.target_id = Some(rec_a.id.clone());
        a.proposal.target_updated_at = Some(rec_a.updated_at.clone());
        let mut b = sample_proposal();
        b.proposal.id = "prop-b".into();
        b.proposal.op = ProposalOp::Supersede;
        b.proposal.text = "Updated claim B.".into();
        b.proposal.target_id = Some(second_record.id.clone());
        b.proposal.target_updated_at = Some(second_record.updated_at.clone());
        file.proposals = vec![a, b];
        let _store = seed_memory(root, &file);

        let mut rt = open_memory_fixture(root);
        rt.update(|s, _| {
            s.memory.tab = Tab::Review;
            s.memory.panel = true;
            s.memory.cursor = Some("prop-a".into());
            s.memory.keyboard = true;
        });
        rt.settle_all();
        rt.frame(0.0);

        memory_key(&mut rt, Key::Text("2".into()));
        assert_eq!(
            rt.state.memory.inbox_choice.as_ref(),
            Some(&("prop-a".into(), 1))
        );

        click_memory_key(&mut rt, "mprop-prop-b");
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("prop-b"));
        assert!(rt.state.memory.inbox_choice.is_none());

        memory_key(&mut rt, Key::Enter);
        wait_for_workers(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "prop-b")
        );
        assert!(
            rt.state
                .memory
                .records
                .iter()
                .any(|r| r.text.as_deref() == Some("Updated claim B.")
                    && r.status == RecordStatus::Active)
        );
    }

    #[test]
    fn open_memory_chooses_tab_when_snapshot_arrives_without_saving_pref() {
        let root = tempfile::tempdir().unwrap();
        let mut s_with_pending = memory_page_state(false);
        s_with_pending.store.root = root.path().to_owned();
        s_with_pending.memory.snapshot_loaded = false;
        s_with_pending.open_memory();
        assert_eq!(s_with_pending.memory.tab, Tab::Accepted);
        assert!(s_with_pending.memory.tab_auto);
        let mut snap = migrated_snapshot();
        snap.file.file.proposals = vec![sample_proposal()];
        s_with_pending.memory.apply_snapshot(snap);
        assert_eq!(s_with_pending.memory.tab, Tab::Review);
        assert!(!s_with_pending.memory.tab_auto);
        assert!(!sidenote::core::UiPrefs::load(root.path()).memory_pending);

        let mut s_empty = memory_page_state(false);
        s_empty.store.root = root.path().to_owned();
        s_empty.memory.snapshot_loaded = false;
        s_empty.open_memory();
        assert_eq!(s_empty.memory.tab, Tab::Accepted);
        assert!(s_empty.memory.tab_auto);
        let mut snap_empty = migrated_snapshot();
        snap_empty.file.file.proposals.clear();
        s_empty.memory.apply_snapshot(snap_empty);
        assert_eq!(s_empty.memory.tab, Tab::Accepted);
        assert!(!s_empty.memory.tab_auto);
        assert!(!sidenote::core::UiPrefs::load(root.path()).memory_pending);

        s_with_pending.memory.tab = Tab::Accepted;
        assert!(s_with_pending.memory.shown_ids().is_empty());
    }

    #[test]
    fn clicking_or_entering_kept_on_cold_open_disables_auto_tab() {
        let cold_state = |root: &Path| {
            let mut s = memory_page_state(true);
            s.store.root = root.to_owned();
            s.memory.snapshot_loaded = false;
            s.open_memory();
            let mut rt = render_memory_page(s, 1320.0);
            rt.on_key = Some(super::super::on_key);
            assert_eq!(rt.state.memory.tab, Tab::Accepted);
            assert!(rt.state.memory.tab_auto);
            rt
        };
        let pending_snap = || {
            let mut snap = migrated_snapshot();
            snap.file.file.proposals = vec![sample_proposal()];
            snap
        };

        let root_click = tempfile::tempdir().unwrap();
        let mut rt = cold_state(root_click.path());
        click_memory_key(&mut rt, "memory-view-Accepted");
        assert!(!rt.state.memory.tab_auto);
        rt.update(|s, _| s.memory.apply_snapshot(pending_snap()));
        assert_eq!(rt.state.memory.tab, Tab::Accepted);

        let root_key = tempfile::tempdir().unwrap();
        let mut rt = cold_state(root_key.path());
        rt.update(|_, tx| tx.focus("memory-view-Accepted", true));
        rt.frame(0.0);
        memory_key(&mut rt, Key::Enter);
        assert!(!rt.state.memory.tab_auto);
        rt.update(|s, _| s.memory.apply_snapshot(pending_snap()));
        assert_eq!(rt.state.memory.tab, Tab::Accepted);

        let root_auto = tempfile::tempdir().unwrap();
        let mut rt = cold_state(root_auto.path());
        rt.update(|s, _| s.memory.apply_snapshot(pending_snap()));
        assert_eq!(rt.state.memory.tab, Tab::Review);
        assert!(!rt.state.memory.tab_auto);
    }

    #[test]
    fn failed_rewrite_requires_explicit_choice_two_for_original() {
        let make_fixture = |root: &Path| {
            let mut file = migrated_snapshot().file.file;
            let mut pp = sample_proposal();
            pp.proposal.id = "failed-rw".into();
            pp.proposal.text = "Original wording from check.".into();
            pp.comment = Some("Please clarify".into());
            file.proposals = vec![pp];
            seed_memory(root, &file);
            let mut rt = open_memory_fixture(root);
            rt.update(|s, _| {
                s.memory.tab = Tab::Review;
                s.memory.panel = true;
            });
            rt.settle_all();
            rt.frame(0.0);
            rt
        };

        let temp_key = tempfile::tempdir().unwrap();
        let mut rt = make_fixture(temp_key.path());
        memory_key(&mut rt, Key::Down);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("failed-rw"));
        assert!(rt.find("prop-choice-2").is_some());
        memory_key(&mut rt, Key::Enter);
        wait_for_workers(&mut rt);
        assert!(
            rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "failed-rw")
        );
        memory_key(&mut rt, Key::Text("2".into()));
        rt.frame(0.0);
        memory_key(&mut rt, Key::Enter);
        wait_for_workers(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "failed-rw")
        );
        assert!(
            rt.state
                .memory
                .records
                .iter()
                .any(|r| r.text.as_deref() == Some("Original wording from check."))
        );

        let temp_btn = tempfile::tempdir().unwrap();
        let mut rt = make_fixture(temp_btn.path());
        memory_key(&mut rt, Key::Down);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("failed-rw"));
        click_memory_key(&mut rt, "prop-choice-2");
        rt.frame(0.0);
        press_memory_button(&mut rt, "prop-accept");
        wait_for_workers(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "failed-rw")
        );
        assert!(
            rt.state
                .memory
                .records
                .iter()
                .any(|r| r.text.as_deref() == Some("Original wording from check."))
        );
    }

    #[test]
    fn supersede_shows_saved_text_exactly_once() {
        const SAVED: &str = "Saved workshop baseline text.";
        let count_saved = |rt: &Runtime<State>| {
            rt.elements()
                .iter()
                .filter(|el| el.text.as_deref() == Some(SAVED))
                .count()
        };

        let temp_plain = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        let mut base = synthetic_record("sup-base", RecordType::Decision, "Workshop");
        base.text = Some(SAVED.into());
        file.records.push(base.clone());
        let mut plain = sample_proposal();
        plain.proposal.id = "sup-plain".into();
        plain.proposal.op = ProposalOp::Supersede;
        plain.proposal.text = "New workshop wording.".into();
        plain.proposal.target_id = Some(base.id.clone());
        plain.proposal.target_updated_at = Some(base.updated_at.clone());
        file.proposals = vec![plain];
        seed_memory(temp_plain.path(), &file);
        let mut rt = open_memory_fixture(temp_plain.path());
        rt.update(|s, _| {
            s.memory.tab = Tab::Review;
            s.memory.panel = true;
            s.memory.cursor = Some("sup-plain".into());
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(count_saved(&rt), 1);

        let temp_rw = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        let mut base = synthetic_record("sup-rw-base", RecordType::Decision, "Workshop");
        base.text = Some(SAVED.into());
        file.records.push(base.clone());
        let mut rw = sample_proposal();
        rw.proposal.id = "sup-rw".into();
        rw.proposal.op = ProposalOp::Supersede;
        rw.proposal.text = "Original update wording.".into();
        rw.proposal.target_id = Some(base.id.clone());
        rw.proposal.target_updated_at = Some(base.updated_at.clone());
        rw.comment = Some("Shorten it".into());
        file.proposals = vec![rw.clone()];
        let store = seed_memory(temp_rw.path(), &file);
        let request = rw.revision_request().unwrap();
        assert!(
            store
                .save_revision(&request, "Revised update wording.")
                .unwrap()
        );
        let mut rt = open_memory_fixture(temp_rw.path());
        rt.update(|s, _| {
            s.memory.tab = Tab::Review;
            s.memory.panel = true;
            s.memory.cursor = Some("sup-rw".into());
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("proposal-saved-now").is_some());
        assert_eq!(count_saved(&rt), 1);
    }

    #[test]
    fn initial_inbox_selection_respects_width_filters_links_and_drafts() {
        let mut s = memory_page_state(true);
        s.memory.tab = Tab::Review;
        s.app_w.set(1320.0);
        s.select_initial_proposal();
        assert!(!s.memory.panel);
        let mut other = sample_proposal();
        other.proposal.id = "other".into();
        other.proposal.project = Some("Other".into());
        s.memory.proposals = vec![sample_proposal(), other];
        s.memory.project = Some("Other".into());
        s.app_w.set(360.0);
        s.select_initial_proposal();
        assert!(!s.memory.panel);
        s.app_w.set(1320.0);
        s.select_initial_proposal();
        assert_eq!(s.memory.cursor.as_deref(), Some("other"));
        assert!(s.memory.panel && !s.memory.keyboard);
        s.memory.project = None;
        s.memory.panel = false;
        s.select_initial_proposal();
        assert!(s.memory.panel);
        assert_eq!(s.memory.cursor.as_deref(), Some("other"));
        s.open_record("other");
        s.select_initial_proposal();
        assert_eq!(s.memory.cursor.as_deref(), Some("other"));
        s.memory.panel = false;
        s.memory.cursor = None;
        s.memory.comment_for = Some("other".into());
        s.memory.comment.text = "Draft".into();
        s.select_initial_proposal();
        assert!(s.memory.cursor.is_none());
        assert_eq!(s.memory.comment.text, "Draft");
    }

    #[test]
    fn open_memory_lands_on_to_close_when_pending_else_kept() {
        let root = tempfile::tempdir().unwrap();
        let mut with_pending = memory_page_state(true);
        with_pending.store.root = root.path().to_owned();
        with_pending.memory.snapshot_loaded = true;
        with_pending.memory.proposals = vec![sample_proposal()];
        with_pending.open_memory();
        assert_eq!(with_pending.memory.tab, Tab::Review);

        let mut empty = memory_page_state(true);
        empty.store.root = root.path().to_owned();
        empty.memory.snapshot_loaded = true;
        empty.open_memory();
        assert_eq!(empty.memory.tab, Tab::Accepted);
    }

    #[test]
    fn inbox_keys_ignored_while_typing_or_dirty_draft() {
        let root = tempfile::tempdir().unwrap();
        let mut state = memory_page_state(true);
        state.store.root = root.path().to_owned();
        state.memory.tab = Tab::Review;
        state.memory.panel = true;
        let mut p1 = sample_proposal();
        p1.proposal.id = "guard-1".into();
        let mut p2 = sample_proposal();
        p2.proposal.id = "guard-2".into();
        state.memory.proposals = vec![p1, p2];
        state.memory.cursor = Some("guard-1".into());
        state.memory.keyboard = true;
        state.memory.last_decision = vec![("rec-1".into(), "2026-01-01T00:00:00Z".into())];
        let mut rt = render_memory_page(state, 1320.0);

        rt.update(|s, _| s.memory.search.focused = true);
        for key in [
            Key::Text("j".into()),
            Key::Text("k".into()),
            Key::Text("1".into()),
            Key::Text("2".into()),
            Key::Text("x".into()),
            Key::Text("z".into()),
            Key::Enter,
        ] {
            memory_key(&mut rt, key);
        }
        assert_eq!(rt.state.memory.search.text, "jk12xz");
        assert_eq!(rt.state.memory.proposals.len(), 2);
        assert_eq!(rt.state.memory.last_decision.len(), 1);

        rt.update(|s, _| {
            s.memory.search.focused = false;
            s.memory.search = TextEdit::default();
            s.memory.cursor = Some("guard-1".into());
            s.memory.comment_for = Some("guard-1".into());
            s.memory.comment = TextEdit::new("unsaved comment");
        });
        for key in [
            Key::Text("j".into()),
            Key::Text("x".into()),
            Key::Text("z".into()),
            Key::Enter,
        ] {
            memory_key(&mut rt, key);
        }
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("guard-1"));
        assert_eq!(rt.state.memory.proposals.len(), 2);
        assert_eq!(rt.state.memory.last_decision.len(), 1);
    }

    #[test]
    fn inbox_failed_save_shows_error_and_keeps_proposal() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut file = migrated_snapshot().file.file;
        let stale_target = synthetic_record("stale-target", RecordType::Decision, "Workshop");
        file.records.push(stale_target.clone());
        let mut stale = sample_proposal();
        stale.proposal.id = "stale-1".into();
        stale.proposal.op = ProposalOp::Supersede;
        stale.proposal.target_id = Some(stale_target.id);
        stale.proposal.target_updated_at = Some("2020-01-01T00:00:00Z".into());
        file.proposals = vec![stale];
        let _store = seed_memory(root, &file);

        let mut rt = open_memory_fixture(root);
        rt.update(|s, _| {
            s.memory.tab = Tab::Review;
            s.memory.panel = true;
        });
        rt.settle_all();
        rt.frame(0.0);

        memory_key(&mut rt, Key::Down);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("stale-1"));
        memory_key(&mut rt, Key::Enter);
        wait_for_workers(&mut rt);
        assert!(rt.state.memory.errors.contains_key("stale-1"));
        assert!(
            rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "stale-1")
        );
    }

    #[test]
    fn memory_last_row_scrolls_clear_of_ask() {
        crate::test_paths::isolate();
        let make_state = |tab: Tab, panel: bool| {
            let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
            let mut s = memory_page_state(true);
            crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
            crate::ui::scene_agents(&mut s, &["codex"]);
            s.memory.snapshot_loaded = true;
            s.memory.tab = tab;
            s.memory.panel = panel;
            s.memory.proposals = (1..=40)
                .map(|i| {
                    let mut pp = sample_proposal();
                    pp.proposal.id = format!("p-{i}");
                    pp.proposal.text = format!("Proposal {i}");
                    pp
                })
                .collect();
            let base_rec = synthetic_record("scroll-base", RecordType::Decision, "Workshop");
            s.memory.records = (1..=40)
                .map(|i| MemoryRecord {
                    id: format!("r-{i}"),
                    text: Some(format!("Kept memory {i}")),
                    status: RecordStatus::Active,
                    ..base_rec.clone()
                })
                .collect();
            s
        };

        for (tab, last_key) in [(Tab::Review, "mprop-p-40"), (Tab::Accepted, "mrow-r-40")] {
            let mut rt = render_memory_page(make_state(tab, false), 390.0);
            rt.update(|_, tx| tx.scroll_to_y("memory-scroll", 10_000.0));
            rt.frame(0.016);
            let [_, ask_top, _, _] = page_rect(&rt, "ask-overlay");
            let [_, list_top, _, _] = page_rect(&rt, "memory-scroll");
            let [_, last_top, _, last_height] = page_rect(&rt, last_key);
            assert!(
                last_top >= list_top && last_top + last_height <= ask_top + 1.0,
                "last row {last_key} on {tab:?} must scroll clear above the Ask bar"
            );
        }

        let mut overlay_state = make_state(Tab::Review, true);
        overlay_state.memory.cursor = Some("p-1".into());
        overlay_state.memory.proposals[0].proposal.rationale = "Long rationale line.\n".repeat(40);
        let mut rt = render_memory_page(overlay_state, 390.0);
        rt.update(|_, tx| tx.scroll_to_y("memory-panel-scroll", 10_000.0));
        rt.frame(0.016);
        let [_, ask_top, _, _] = page_rect(&rt, "ask-overlay");
        let [_, panel_top, _, _] = page_rect(&rt, "memory-panel-scroll");
        let [_, last_top, _, last_h] = page_rect(&rt, "memory-comment-p-1");
        assert!(
            last_top >= panel_top && last_top + last_h <= ask_top + 1.0,
            "last content in overlay panel must scroll clear above the Ask bar"
        );
    }

    #[test]
    fn inbox_keys_work_on_all_tab_and_ignore_filtered_out() {
        let temp = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        let all_target = synthetic_record("all-target", RecordType::Decision, "Workshop");
        file.records.push(all_target.clone());
        let mut vis = sample_proposal();
        vis.proposal.id = "all-vis".into();
        vis.proposal.op = ProposalOp::Supersede;
        vis.proposal.record_type = RecordType::Decision;
        vis.proposal.target_id = Some(all_target.id.clone());
        vis.proposal.target_updated_at = Some(all_target.updated_at.clone());
        let mut hidden = sample_proposal();
        hidden.proposal.id = "all-hidden".into();
        hidden.proposal.record_type = RecordType::Person;
        file.proposals = vec![vis, hidden];
        seed_memory(temp.path(), &file);

        let mut rt = open_memory_fixture(temp.path());
        rt.update(|s, _| {
            s.memory.tab = Tab::All;
            s.memory.kind = Some(RecordType::Decision);
            s.memory.panel = true;
            s.memory.cursor = Some("all-hidden".into());
            s.memory.keyboard = true;
        });
        rt.settle_all();
        rt.frame(0.0);

        memory_key(&mut rt, Key::Text("2".into()));
        assert!(rt.state.memory.inbox_choice.is_none());
        memory_key(&mut rt, Key::Text("x".into()));
        wait_for_workers(&mut rt);
        assert!(
            rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "all-hidden")
        );

        rt.update(|s, _| {
            s.memory.cursor = Some("all-vis".into());
            s.memory.inbox_choice = None;
        });
        rt.settle_all();
        rt.frame(0.0);

        memory_key(&mut rt, Key::Text("2".into()));
        assert_eq!(
            rt.state.memory.inbox_choice.as_ref(),
            Some(&("all-vis".into(), 1))
        );
        memory_key(&mut rt, Key::Text("1".into()));
        assert_eq!(
            rt.state.memory.inbox_choice.as_ref(),
            Some(&("all-vis".into(), 0))
        );
        memory_key(&mut rt, Key::Text("x".into()));
        wait_for_workers(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "all-vis")
        );
    }

    #[test]
    fn enter_on_every_other_focusable_control_does_not_decide_proposal() {
        let make_rt = |root: &Path| {
            let mut file = migrated_snapshot().file.file;
            let target = synthetic_record("fg-target", RecordType::Decision, "Workshop");
            file.records.push(target.clone());
            let mut pp = sample_proposal();
            pp.proposal.id = "focus-guard-1".into();
            pp.proposal.op = ProposalOp::Supersede;
            pp.proposal.target_id = Some(target.id.clone());
            pp.proposal.target_updated_at = Some(target.updated_at.clone());
            pp.comment = Some("Draft comment".into());
            file.proposals = vec![pp];
            seed_memory(root, &file);
            let mut rt = open_memory_fixture(root);
            press_memory_button(&mut rt, "memory-view-Pending");
            click_memory_key(&mut rt, "mprop-focus-guard-1");
            rt
        };
        let probe_root = tempfile::tempdir().unwrap();
        let probe = make_rt(probe_root.path());
        let allowed = [
            "prop-accept",
            "prop-reject",
            "mprop-focus-guard-1",
            "memory-pane",
            "memory-panel",
            "memory-panel-scroll",
            "memory-deck-card",
        ];
        let controls: Vec<String> = probe
            .elements()
            .into_iter()
            .filter(|el| el.focusable && el.path.split('/').any(|seg| seg == "memory-pane"))
            .filter_map(|el| el.key)
            .filter(|key| !allowed.contains(&key.as_str()))
            .collect();
        assert!(!controls.is_empty());
        for key in controls {
            let root = tempfile::tempdir().unwrap();
            let mut rt = make_rt(root.path());
            let records_before = rt.state.memory.records.clone();
            rt.update(|_, tx| tx.focus(&key, true));
            rt.frame(0.0);
            memory_key(&mut rt, Key::Enter);
            wait_memory(&mut rt);
            assert!(
                rt.state
                    .memory
                    .proposals
                    .iter()
                    .any(|p| p.proposal.id == "focus-guard-1"),
                "Enter on focused {key} must not accept or reject focus-guard-1"
            );
            assert_eq!(
                rt.state.memory.records, records_before,
                "Enter on focused {key} must not change saved records"
            );
        }
    }

    #[test]
    fn enter_on_focused_accept_accepts_once() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        let mut pp = sample_proposal();
        pp.proposal.id = "acc-once".into();
        pp.proposal.text = "Accept once claim.".into();
        file.proposals = vec![pp];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        click_memory_key(&mut rt, "mprop-acc-once");
        rt.update(|_, tx| tx.focus("prop-accept", true));
        rt.frame(0.0);
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert!(rt.state.memory.proposals.is_empty());
        assert_eq!(rt.state.memory.records.len(), 1);
        assert_eq!(rt.state.memory.records[0].id, "memory-acc-once");
    }

    #[test]
    fn enter_on_the_open_proposal_row_still_accepts_it() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        let mut pp = sample_proposal();
        pp.proposal.id = "row-enter".into();
        file.proposals = vec![pp];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        click_memory_key(&mut rt, "mprop-row-enter");
        rt.update(|_, tx| tx.focus("mprop-row-enter", true));
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.focused && el.key.as_deref() == Some("mprop-row-enter"))
        );
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert!(rt.state.memory.proposals.is_empty());
        assert_eq!(rt.state.memory.records.len(), 1);
    }

    #[test]
    fn enter_on_dimmed_accept_does_nothing() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        let mut pp = sample_proposal();
        pp.proposal.id = "acc-dim".into();
        pp.comment = Some("Unapplied rewrite comment".into());
        file.proposals = vec![pp];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        click_memory_key(&mut rt, "mprop-acc-dim");
        rt.update(|_, tx| tx.focus("prop-accept", true));
        rt.frame(0.0);
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert!(
            rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "acc-dim")
        );
        assert!(rt.state.memory.records.is_empty());
    }

    #[test]
    fn click_choice_two_then_enter_executes_choice_two() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        let target = synthetic_record("c2-target", RecordType::Decision, "Workshop");
        file.records.push(target.clone());
        let mut pp = sample_proposal();
        pp.proposal.id = "c2-prop".into();
        pp.proposal.op = ProposalOp::Supersede;
        pp.proposal.target_id = Some(target.id.clone());
        pp.proposal.target_updated_at = Some(target.updated_at.clone());
        file.proposals = vec![pp];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        click_memory_key(&mut rt, "mprop-c2-prop");
        click_memory_key(&mut rt, "prop-choice-2");
        assert_eq!(
            rt.state.memory.inbox_choice.as_ref(),
            Some(&("c2-prop".into(), 1))
        );
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "c2-prop")
        );
        assert_eq!(rt.state.memory.records.len(), 1);
        assert_eq!(rt.state.memory.records[0].id, target.id);
    }

    #[test]
    fn tab_to_unselected_choice_and_enter_only_selects_it() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        let target = synthetic_record("unsel-target", RecordType::Decision, "Workshop");
        file.records.push(target.clone());
        let mut pp = sample_proposal();
        pp.proposal.id = "unsel-prop".into();
        pp.proposal.op = ProposalOp::Supersede;
        pp.proposal.target_id = Some(target.id.clone());
        pp.proposal.target_updated_at = Some(target.updated_at.clone());
        file.proposals = vec![pp];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        press_memory_button(&mut rt, "memory-view-Pending");
        click_memory_key(&mut rt, "mprop-unsel-prop");
        assert!(rt.state.memory.inbox_choice.is_none());

        rt.update(|_, tx| tx.focus("prop-choice-1", true));
        rt.frame(0.0);
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert_eq!(
            rt.state.memory.inbox_choice.as_ref(),
            Some(&("unsel-prop".into(), 0))
        );
        assert!(
            rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "unsel-prop")
        );

        rt.update(|_, tx| tx.focus("prop-choice-2", true));
        rt.frame(0.0);
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert_eq!(
            rt.state.memory.inbox_choice.as_ref(),
            Some(&("unsel-prop".into(), 1))
        );
        assert!(
            rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "unsel-prop")
        );
    }

    #[test]
    fn sidebar_open_then_two_and_enter_applies_choice_two() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        let target = synthetic_record("sb-target", RecordType::Decision, "Workshop");
        file.records.push(target.clone());
        let mut pp = sample_proposal();
        pp.proposal.id = "sb-c2-prop".into();
        pp.proposal.op = ProposalOp::Supersede;
        pp.proposal.target_id = Some(target.id.clone());
        pp.proposal.target_updated_at = Some(target.updated_at.clone());
        file.proposals = vec![pp];
        seed_memory(root.path(), &file);
        let mut rt = open_memory_fixture(root.path());
        rt.update(|s, _| {
            s.memory.tab = Tab::Review;
            s.memory.panel = true;
            s.memory.cursor = Some("sb-c2-prop".into());
        });
        rt.settle_all();
        rt.frame(0.0);
        memory_key(&mut rt, Key::Text("2".into()));
        assert_eq!(
            rt.state.memory.inbox_choice.as_ref(),
            Some(&("sb-c2-prop".into(), 1))
        );
        memory_key(&mut rt, Key::Enter);
        wait_memory(&mut rt);
        assert!(
            !rt.state
                .memory
                .proposals
                .iter()
                .any(|p| p.proposal.id == "sb-c2-prop")
        );
        assert_eq!(rt.state.memory.records.len(), 1);
        assert_eq!(rt.state.memory.records[0].id, target.id);
    }

    fn synthetic_meeting_with_line(
        id: &str,
        title: &str,
        started_rfc3339: Option<&str>,
        who: &str,
        line_text: &str,
    ) -> sidenote::core::Meeting {
        sidenote::core::Meeting {
            source_device_id: None,
            folder: Default::default(),
            device: None,
            id: id.into(),
            title: title.into(),
            diary_title: String::new(),
            summary: Default::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: String::new(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            interrupted: false,
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: vec![sidenote::core::Line {
                at: "00:01:00".into(),
                seconds: Some(60),
                who: who.into(),
                language: String::new(),
                text: line_text.into(),
            }]
            .into(),
            started: started_rfc3339
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Local)),
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
        }
    }

    #[test]
    fn proposal_choices_show_quote_speaker_source_and_effect() {
        let m1 = synthetic_meeting_with_line(
            "m-march",
            "Workshop planning",
            Some("2026-11-25T12:00:00Z"),
            "Ravi",
            "The pilot rate is the same until March.",
        );
        let m2 = synthetic_meeting_with_line(
            "m-feb",
            "Courier options review",
            Some("2026-11-24T12:00:00Z"),
            "Sam",
            "The courier contract runs to the end of February.",
        );

        let mut update_state = memory_page_state(true);
        update_state.memory.tab = Tab::Review;
        update_state.meetings = vec![m1, m2];
        let mut target = synthetic_record("pilot-end", RecordType::Decision, "Pilot");
        target.text = Some("The pilot ends in February.".into());
        target.sources = vec![MemorySource::Meeting {
            reference: "[[m-feb@00:01:00]]".into(),
        }];
        let mut pp = sample_proposal();
        pp.proposal.id = "pilot-update".into();
        pp.proposal.op = ProposalOp::Supersede;
        pp.proposal.target_id = Some(target.id.clone());
        pp.proposal.target_updated_at = Some(target.updated_at.clone());
        pp.proposal.text = "The pilot ends in March.".into();
        pp.proposal.sources = vec![MemorySource::Meeting {
            reference: "[[m-march@00:01:00]]".into(),
        }];
        update_state.memory.records = vec![target];
        update_state.memory.proposals = vec![pp];
        update_state.memory.panel = true;
        update_state.memory.cursor = Some("pilot-update".into());

        let mut rt = render_memory_page(update_state, 1320.0);
        assert!(has_text(
            &rt,
            "Ravi: \u{201c}The pilot rate is the same until March.\u{201d}"
        ));
        assert!(has_text(
            &rt,
            "Sam: \u{201c}The courier contract runs to the end of February.\u{201d}"
        ));
        assert!(has_text(&rt, "Workshop planning, 25 Nov"));
        assert!(has_text(&rt, "Courier options review, 24 Nov"));
        assert!(has_text(&rt, "Replaces the saved version"));
        assert!(has_text(
            &rt,
            "Rejects this update and leaves memory unchanged"
        ));
        assert!(rt.find("proposal-saved-now").is_none());

        click_memory_key(&mut rt, "prop-choice-1-source");
        assert_eq!(rt.state.selected.as_deref(), Some("m-march"));
        assert!(rt.state.memory_back);

        let mut add_state = memory_page_state(true);
        add_state.memory.tab = Tab::Review;
        let mut add_pp = sample_proposal();
        add_pp.proposal.id = "pilot-add".into();
        add_pp.proposal.op = ProposalOp::Add;
        add_pp.proposal.text = "Third clinic opens on Thursdays.".into();
        add_state.memory.proposals = vec![add_pp];
        add_state.memory.panel = true;
        add_state.memory.cursor = Some("pilot-add".into());
        let add_rt = render_memory_page(add_state, 1320.0);
        assert!(has_text(&add_rt, "Saves this to Memory"));
        assert!(add_rt.find("prop-choice-2").is_none());
    }

    #[test]
    fn proposal_choice_omits_missing_speaker_quote_or_meeting() {
        let no_speaker = synthetic_meeting_with_line(
            "m-anon",
            "Anon review",
            None,
            "",
            "Rate stays fixed until March.",
        );
        let empty_quote = synthetic_meeting_with_line(
            "m-empty",
            "Empty quote note",
            Some("2026-11-22T12:00:00Z"),
            "Priya",
            "   ",
        );
        let meetings = [no_speaker, empty_quote];

        let ev_no_speaker = choice_evidence(
            &[MemorySource::Meeting {
                reference: "[[m-anon@00:01:00]]".into(),
            }],
            &meetings,
        );
        assert_eq!(
            ev_no_speaker.quote.as_deref(),
            Some("\u{201c}Rate stays fixed until March.\u{201d}")
        );
        assert_eq!(ev_no_speaker.source_label.as_deref(), Some("Anon review"));

        let ev_empty_quote = choice_evidence(
            &[MemorySource::Meeting {
                reference: "[[m-empty@00:01:00]]".into(),
            }],
            &meetings,
        );
        assert_eq!(ev_empty_quote.quote, None);
        assert_eq!(
            ev_empty_quote.source_label.as_deref(),
            Some("Empty quote note, 22 Nov")
        );

        let ev_unknown = choice_evidence(
            &[MemorySource::Meeting {
                reference: "[[missing@00:01:00]]".into(),
            }],
            &meetings,
        );
        assert_eq!(ev_unknown, ChoiceEvidence::default());

        let mut state = memory_page_state(true);
        state.memory.tab = Tab::Review;
        state.meetings = meetings.to_vec();
        let mut pp = sample_proposal();
        pp.proposal.id = "no-speaker-prop".into();
        pp.proposal.op = ProposalOp::Add;
        pp.proposal.sources = vec![MemorySource::Meeting {
            reference: "[[m-anon@00:01:00]]".into(),
        }];
        state.memory.proposals = vec![pp];
        state.memory.panel = true;
        state.memory.cursor = Some("no-speaker-prop".into());
        let rt = render_memory_page(state, 1320.0);
        assert!(rt.find("prop-choice-1-quote").is_some());
        assert!(rt.find("prop-choice-1-source").is_some());
        assert!(
            !rt.elements()
                .iter()
                .any(|el| el.text.as_deref().is_some_and(|t| t.starts_with(": ")))
        );

        let mut missing_state = memory_page_state(true);
        missing_state.memory.tab = Tab::Review;
        let mut missing_pp = sample_proposal();
        missing_pp.proposal.id = "missing-meeting-prop".into();
        missing_pp.proposal.op = ProposalOp::Add;
        missing_pp.proposal.sources = vec![MemorySource::Meeting {
            reference: "[[missing@00:01:00]]".into(),
        }];
        missing_state.memory.proposals = vec![missing_pp];
        missing_state.memory.panel = true;
        missing_state.memory.cursor = Some("missing-meeting-prop".into());
        let missing_rt = render_memory_page(missing_state, 1320.0);
        assert!(missing_rt.find("prop-choice-1-quote").is_none());
        assert!(missing_rt.find("prop-choice-1-source").is_none());
    }

    #[test]
    fn inbox_copy_only_uses_supplied_content_and_repeated_dates() {
        let day = NaiveDate::from_ymd_opt(2026, 11, 1);
        assert_eq!(
            inbox_copy("2026-11-01 — Pilot: March or February?", day),
            (Some("Pilot"), "March or February?")
        );
        assert_eq!(
            inbox_copy("Pickup\nAt 09:00?", None),
            (Some("Pickup"), "At 09:00?")
        );
        for claim in [
            "",
            "2026-11-01",
            "2026-11-02: Workshop starts.",
            "1 Nov 2025: Workshop starts",
            "Pickup at 09:00.",
            "Who owns it?",
        ] {
            assert_eq!(inbox_copy(claim, day), (None, claim));
        }
    }

    #[test]
    fn set_aside_refresh_preserves_pending_rows_and_cursor() {
        let view = |status| {
            let mut view = migrated_snapshot().file;
            let mut decided = sample_proposal();
            decided.proposal.id = "decided".into();
            decided.status = status;
            view.file.proposals = vec![sample_proposal(), decided];
            view
        };
        let mut state = memory_page_state(true);
        let m = &mut state.memory;
        m.tab = Tab::Review;
        m.apply_file(view(ProposalStatus::Accepted));
        m.cursor = Some("sample".into());
        let ids = m.shown_ids();
        assert_eq!(ids, ["sample"]);
        assert_eq!(m.set_aside, 0);
        assert!(!m.matches_view(&view(ProposalStatus::Rejected)));
        assert!(m.apply_file(view(ProposalStatus::Rejected)));
        assert!(m.matches_view(&view(ProposalStatus::Rejected)));
        assert_eq!(m.set_aside, 1);
        assert_eq!(m.shown_ids(), ids);
        assert_eq!(m.cursor.as_deref(), Some("sample"));
        assert!(m.replace_entries(view(ProposalStatus::Rejected).file));
        assert_eq!(m.set_aside, 0);
        assert!(m.apply_file(view(ProposalStatus::Rejected)));
        assert_eq!(m.set_aside, 1);
    }

    #[test]
    fn set_aside_excludes_guarded_sources() {
        let root = tempfile::tempdir().unwrap();
        let mut file = migrated_snapshot().file.file;
        let mut visible = sample_proposal();
        visible.status = ProposalStatus::Rejected;
        let mut hidden = visible.clone();
        hidden.proposal.id = "hidden".into();
        hidden.proposal.sources.push(MemorySource::Meeting {
            reference: "[[1800000000001-1@00:05]]".into(),
        });
        file.proposals = vec![visible, hidden];
        let store = seed_memory(root.path(), &file);
        fixture_file(
            &root
                .path()
                .join("local/recording-guard/1800000000001-1.json"),
            "unreadable receipt",
        );
        assert_eq!(store.load().unwrap().proposals.len(), 2);
        assert_eq!(MemoryView::read(&store).unwrap().set_aside(), 1);
    }

    #[test]
    fn set_aside_footer_only_on_populated_unfiltered_to_close_list() {
        let render = |edit: fn(&mut MemState)| {
            let mut state = memory_page_state(true);
            let m = &mut state.memory;
            m.tab = Tab::Review;
            let mut view = migrated_snapshot().file;
            view.file.proposals.push(sample_proposal());
            for id in ["first", "second"] {
                let mut rejected = sample_proposal();
                rejected.proposal.id = id.into();
                rejected.status = ProposalStatus::Rejected;
                view.file.proposals.push(rejected);
            }
            m.apply_file(view);
            edit(m);
            render_memory_page(state, 1280.0)
        };
        let rt = render(|m| m.search = TextEdit::new("  "));
        assert!(has_text(&rt, "2 set aside"));
        let row = page_rect(&rt, "mprop-sample");
        assert_eq!(row[3], Size::MEMORY_ROW);
        assert!(page_rect(&rt, "memory-set-aside")[1] >= row[1] + row[3] + Space::X12);
        let suppressed: &[fn(&mut MemState)] = &[
            |m| m.set_aside = 0,
            |m| m.kind = Some(RecordType::Decision),
            |m| m.project = Some("Workshop".into()),
            |m| m.person = Some("Ada".into()),
            |m| m.meeting = Some("meeting".into()),
            |m| m.search = TextEdit::new("library"),
            |m| m.refresh_error = Some("Unavailable".into()),
            |m| m.proposals.clear(),
            |m| m.migrated = false,
            |m| m.tab = Tab::All,
            |m| m.tab = Tab::Accepted,
            |m| m.tab = Tab::Conflicts,
            |m| m.layout_choice = layout::LayoutChoice::Deck,
        ];
        for (i, &edit) in suppressed.iter().enumerate() {
            assert!(
                render(edit).presented("memory-set-aside").is_none(),
                "case {i}"
            );
        }
    }

    #[test]
    fn to_close_row_stays_on_one_line_wide_and_narrow() {
        let long_question = "Should we keep the pilot discount fixed until March across every clinic in the northern region and extend the courier pickup schedule? ".repeat(4);
        for (width, sidebar_open) in [
            (1320.0, true),
            (1280.0, true),
            (390.0, false),
            (360.0, false),
        ] {
            let mut state = memory_page_state(true);
            state.sidebar_open.set(sidebar_open);
            state.memory.tab = Tab::Review;
            let mut pp = sample_proposal();
            pp.proposal.id = "long-row".into();
            pp.proposal.project = Some("Northern Clinic Operations Pilot".into());
            pp.proposal.text = long_question.clone();
            state.memory.proposals = vec![pp];
            let rt = render_memory_page(state, width);
            let row_rect = page_rect(&rt, "mprop-long-row");
            assert_eq!(row_rect[3], Size::MEMORY_ROW, "at {width}px");
            assert!(
                row_rect[0] + row_rect[2] <= width,
                "row overflows frame at {width}px: {row_rect:?}"
            );
            let row_texts: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|el| {
                    el.text.is_some() && el.path.split('/').any(|seg| seg == "mprop-long-row")
                })
                .collect();
            assert!(!row_texts.is_empty(), "at {width}px");
            for el in row_texts {
                assert!(
                    el.rect[3] <= roles::COMPACT_SECTION.lh + 0.5,
                    "text wrapped in mprop-long-row at {width}px: {:?} rect={:?}",
                    el.text,
                    el.rect
                );
            }
        }
    }

    #[test]
    fn kept_rows_align_with_the_group_and_reserve_the_date() {
        use sidenote::core::ThemeMode;

        crate::test_paths::isolate();
        let long = "Save the workshop schedule for the next planning session. ".repeat(12);
        let long = long.trim_end();
        for width in [1320.0, 360.0] {
            for dark in [false, true] {
                let mut state = memory_page_state(true);
                state.sidebar_open.set(false);
                state.theme_mode = if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
                let m = &mut state.memory;
                m.snapshot_loaded = true;
                m.tab = Tab::Accepted;
                let opened = width > 360.0;
                m.panel = opened;
                m.keyboard = !opened;
                m.cursor = Some("chosen".into());
                m.kept_collapsed.push(KeptGroup::Plans);
                let mut dated = synthetic_record("dated", RecordType::Decision, "Workshop");
                dated.text = Some(long.into());
                dated.last_confirmed = Some("2026-03-12T12:00:00Z".into());
                let date = parse_day(dated.last_confirmed.as_deref().unwrap())
                    .unwrap()
                    .format("%-d %b")
                    .to_string();
                m.records = vec![
                    dated,
                    synthetic_record("chosen", RecordType::Decision, "Workshop"),
                    synthetic_record("hidden", RecordType::Commitment, "Workshop"),
                ];
                let rt = render_memory_page(state, width);
                let elements: Vec<_> = rt.elements().into_iter().filter(|e| !e.exiting).collect();
                let keyed = |key: &str| {
                    elements
                        .iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .unwrap()
                };
                let within = |key: &str, label: &str| {
                    elements
                        .iter()
                        .find(|e| {
                            e.path.split('/').any(|part| part == key)
                                && e.text.as_deref() == Some(label)
                        })
                        .unwrap()
                };
                let [left, _, viewport, _] = keyed("memory-scroll").rect;
                let [x, y, w, h] = keyed("memory-collapse-Decisions").rect;
                let first = keyed("mrow-dated");
                let second = keyed("mrow-chosen");
                assert_eq!(h, 34.0);
                assert_eq!(first.rect, [x - 10.0, y + h, w + 20.0, 34.0]);
                assert_eq!(second.rect, [x - 10.0, y + h + 34.0, w + 20.0, 34.0]);
                assert!(
                    second.rect[0] >= left && second.rect[0] + second.rect[2] <= left + viewport
                );
                assert_eq!(
                    keyed("memory-collapse-Plans").rect[1],
                    second.rect[1] + 44.0
                );
                assert!(
                    !elements
                        .iter()
                        .any(|e| e.key.as_deref() == Some("mrow-hidden"))
                );
                let label = within("memory-collapse-Decisions", "Decisions");
                let claim = within("mrow-dated", long);
                let when = within("mrow-dated", &date);
                let chosen = within("mrow-chosen", "Synthetic workshop reference");
                assert_eq!(label.rect[0], x + 22.0);
                assert_eq!(claim.rect[0], label.rect[0]);
                assert!(claim.text_cut && !claim.wrap && !when.text_cut);
                assert_eq!(claim.help.as_deref(), Some(long));
                assert!(claim.rect[0] + claim.rect[2] + 10.0 <= when.rect[0] + 0.5);
                assert!((when.rect[0] + when.rect[2] - x - w).abs() <= 0.5);
                let p = theme::palette(dark);
                assert_eq!(second.fill, p.sel);
                assert_eq!(second.radius, 8.0);
                for (el, size, color) in [
                    (claim, 13.0, p.body),
                    (chosen, 13.0, if opened { p.ink } else { p.body }),
                    (when, 12.0, p.faint),
                ] {
                    let style = el.text_style.as_ref().unwrap();
                    assert_eq!(
                        (style.size, style.weight, style.line_height),
                        (size, 400.0, 20.0)
                    );
                    assert_eq!(el.text_color, Some(color));
                }
            }
        }
    }

    #[test]
    fn kept_tab_groups_all_record_types_and_filters_counts() {
        let make = |id: &str, kind: RecordType, text: &str| {
            let mut r = synthetic_record(id, kind, "Pilot");
            r.text = Some(text.into());
            r
        };
        let mut state = memory_page_state(true);
        state.memory.tab = Tab::Accepted;
        state.memory.records = vec![
            make("p1", RecordType::Person, "Sam leads the courier rollout"),
            make(
                "pr1",
                RecordType::Project,
                "Courier rollout covers two sites",
            ),
            make(
                "q1",
                RecordType::Question,
                "Does Saturday pickup cost extra",
            ),
            make("s1", RecordType::Story, "Pilot invoices go out monthly"),
            make("d1", RecordType::Decision, "Pilot ends on 31 March"),
            make(
                "c1",
                RecordType::Commitment,
                "Board sees results on 14 April",
            ),
        ];

        assert_eq!(kept_group(RecordType::Decision), KeptGroup::Decisions);
        assert_eq!(kept_group(RecordType::Commitment), KeptGroup::Plans);
        assert_eq!(kept_group(RecordType::Person), KeptGroup::People);
        assert_eq!(kept_group(RecordType::Project), KeptGroup::Facts);
        assert_eq!(kept_group(RecordType::Story), KeptGroup::Facts);
        assert_eq!(kept_group(RecordType::Question), KeptGroup::Facts);

        assert_eq!(
            state.memory.shown_ids(),
            vec!["d1", "c1", "pr1", "q1", "s1", "p1"]
        );

        let rt = render_memory_page(state, 1320.0);
        let label_of = |key: &str| {
            rt.elements()
                .iter()
                .find(|el| el.key.as_deref() == Some(key))
                .and_then(|el| el.label.clone())
        };
        assert_eq!(
            label_of("memory-collapse-Decisions").as_deref(),
            Some("Collapse Decisions, 1")
        );
        assert_eq!(
            label_of("memory-collapse-Plans").as_deref(),
            Some("Collapse Plans, 1")
        );
        assert_eq!(
            label_of("memory-collapse-Facts").as_deref(),
            Some("Collapse Facts, 3")
        );
        assert_eq!(
            label_of("memory-collapse-People").as_deref(),
            Some("Collapse People, 1")
        );
        assert!(
            page_rect(&rt, "memory-collapse-Decisions")[1]
                < page_rect(&rt, "memory-collapse-Plans")[1]
        );
        assert!(
            page_rect(&rt, "memory-collapse-Plans")[1] < page_rect(&rt, "memory-collapse-Facts")[1]
        );
        assert!(
            page_rect(&rt, "memory-collapse-Facts")[1]
                < page_rect(&rt, "memory-collapse-People")[1]
        );

        let mut filtered = memory_page_state(true);
        filtered.memory.tab = Tab::Accepted;
        filtered.memory.records = vec![
            make("p1", RecordType::Person, "Sam leads the courier rollout"),
            make(
                "pr1",
                RecordType::Project,
                "Courier rollout covers two sites",
            ),
            make("d1", RecordType::Decision, "Pilot ends on 31 March"),
            make(
                "c1",
                RecordType::Commitment,
                "Board sees results on 14 April",
            ),
        ];
        filtered.memory.search = TextEdit::new("courier");
        let rt_filtered = render_memory_page(filtered, 1320.0);
        assert!(rt_filtered.find("memory-collapse-Decisions").is_none());
        assert!(rt_filtered.find("memory-collapse-Plans").is_none());
        assert_eq!(
            rt_filtered
                .elements()
                .iter()
                .find(|el| el.key.as_deref() == Some("memory-collapse-Facts"))
                .and_then(|el| el.label.as_deref()),
            Some("Collapse Facts, 1")
        );
        assert_eq!(
            rt_filtered
                .elements()
                .iter()
                .find(|el| el.key.as_deref() == Some("memory-collapse-People"))
                .and_then(|el| el.label.as_deref()),
            Some("Collapse People, 1")
        );
        assert_eq!(rt_filtered.state.memory.shown_ids(), vec!["pr1", "p1"]);
    }

    #[test]
    fn used_in_opens_a_renamed_project_by_its_kept_id() {
        let root = tempfile::tempdir().unwrap();
        let mut state = memory_page_state(true);
        state.config.features.projects = true;
        state.tasks.store = sidenote::core::TaskStore::new(root.path().into());
        state.tasks.store.add_project("Vendor pilot").unwrap();
        state.tasks.projects = state
            .tasks
            .store
            .rename_project("Vendor pilot", "Supplier pilot")
            .unwrap();
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();
        state.memory.tab = Tab::Accepted;
        state.memory.panel = true;
        state.memory.cursor = Some("cur".into());
        state.memory.records = vec![synthetic_record(
            "cur",
            RecordType::Decision,
            "Supplier pilot",
        )];
        let mut rt = render_memory_page(state, 1320.0);
        click_memory_key(&mut rt, "mem-kept-used-project");
        assert_eq!(
            rt.state.hub.project_id,
            Some(sidenote::core::areas::project_id("Vendor pilot"))
        );
    }

    #[test]
    fn kept_summary_skips_an_undone_change() {
        let row = |operation: &str, at: &str, undone| HistoryRow {
            record_id: "cur".into(),
            operation: operation.into(),
            at: at.into(),
            decision: None,
            comment_label: None,
            can_undo: false,
            undone,
        };
        let mut state = memory_page_state(true);
        let record = synthetic_record("cur", RecordType::Decision, "Vendor pilot");
        let accepted = || row("accept_proposal", "2026-11-03T09:00:00Z", false);
        let changed_at = "2026-11-25T11:00:00Z";
        let decided = Some(format!(
            "You decided this on {}.",
            day_text("2026-11-03T09:00:00Z")
        ));
        for operation in ["confirm", "edit"] {
            state.memory.history = vec![accepted(), row(operation, changed_at, false)];
            assert_ne!(kept_decided_line(&state.memory, &record), decided);
            state.memory.history = vec![accepted(), row(operation, changed_at, true)];
            assert_eq!(kept_decided_line(&state.memory, &record), decided);
        }
    }

    #[test]
    fn accepted_and_recent_memories_open_the_annotation_step() {
        crate::test_paths::isolate();
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let captures =
            sidenote::core::annotations::scan(&fixtures.join("tests/fixtures/annotations"))
                .captures;
        let source = MemorySource::from_annotation_frame(&captures[0], 2).unwrap();
        let folder = captures[0].folder.clone();

        let mut state = memory_page_state(true);
        state.config.features.annotations = true;
        state.annotations.captures = captures.clone();
        state.memory.tab = Tab::Accepted;
        state.memory.panel = true;
        state.memory.cursor = Some("cur".into());
        let mut record = synthetic_record("cur", RecordType::Decision, "Vendor pilot");
        record.sources = vec![source];
        state.memory.records = vec![record.clone()];
        let mut rt = render_memory_page(state, 1320.0);
        assert!(!has_text(&rt, "KB revision not recorded"));
        assert!(!rt.state.annotations.open);
        click_memory_key(&mut rt, "mp-cur-0-annotation");
        assert!(rt.state.annotations.open);

        let mut s = memory_page_state(true);
        s.config.features.annotations = true;
        s.annotations.captures = captures;
        s.annotations.open = true;
        s.memory.records = vec![record];
        let mut rt = Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                landing::sources(s, &s.memory.records[0].sources, "recent-0", p)
            },
            (640.0, 400.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        click_memory_key(&mut rt, "recent-0-source-0-annotation");
        assert_eq!(rt.state.annotations.selected.as_ref(), Some(&folder));
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
    }

    #[test]
    fn kept_panel_orders_sections_opens_source_and_handles_before_states() {
        let mut state = memory_page_state(true);
        state.memory.tab = Tab::Accepted;
        state.memory.panel = true;
        state.memory.cursor = Some("cur".into());
        state.meetings = vec![synthetic_meeting(
            "m-src",
            "Workshop planning",
            "2026-11-25T10:00:00Z",
        )];

        let mut prev = synthetic_record("old", RecordType::Decision, "Vendor pilot");
        prev.text = Some("Pilot runs to March".into());
        prev.status = RecordStatus::Superseded;
        prev.updated_at = "2026-11-03T09:00:00Z".into();

        let mut cur = synthetic_record("cur", RecordType::Decision, "Vendor pilot");
        cur.text = Some("The pilot ends on 31 March".into());
        cur.basis = Basis::OwnerConfirmed;
        cur.last_confirmed = Some("2026-11-25T11:00:00Z".into());
        cur.supersedes = Some("old".into());
        cur.sources = vec![MemorySource::Meeting {
            reference: "[[m-src@00:01:00]]".into(),
        }];

        state.memory.records = vec![prev, cur];
        let mut rt = render_memory_page(state, 1320.0);
        rt.on_key = Some(super::super::on_key);
        let y_decided = page_rect(&rt, "mem-kept-decided")[1];
        let y_sources = page_rect(&rt, "mem-kept-sources")[1];
        let y_used = page_rect(&rt, "mem-kept-used-in")[1];
        let y_before = page_rect(&rt, "mem-kept-before")[1];
        let y_history = page_rect(&rt, "mem-history-toggle")[1];
        assert!(y_decided < y_sources);
        assert!(y_sources < y_used);
        assert!(y_used < y_before);
        assert!(y_before < y_history);
        assert!(has_text(&rt, "WHERE IT CAME FROM"));
        assert!(has_text(&rt, "Workshop planning"));
        assert!(has_text(&rt, "25 Nov"));
        assert!(has_text(&rt, "USED IN"));
        assert!(has_text(&rt, "Vendor pilot"));
        assert!(has_text(&rt, "BEFORE"));
        assert!(has_text(&rt, "Pilot runs to March"));
        assert!(has_text(&rt, "3 Nov"));
        assert!(rt.find("mem-edit").is_some());
        assert!(rt.find("mem-forget").is_some());
        assert!(!rt.state.memory.history_open);

        click_memory_key(&mut rt, "mp-cur-src-0");
        assert_eq!(rt.state.selected.as_deref(), Some("m-src"));

        let mut no_before = memory_page_state(true);
        no_before.memory.tab = Tab::Accepted;
        no_before.memory.panel = true;
        no_before.memory.cursor = Some("solo".into());
        let mut solo = synthetic_record("solo", RecordType::Decision, "");
        solo.project = None;
        solo.text = Some("Solo decision".into());
        no_before.memory.records = vec![solo];
        let rt_solo = render_memory_page(no_before, 1320.0);
        assert!(rt_solo.find("mem-kept-before").is_none());
        assert!(rt_solo.find("mem-kept-used-in").is_none());

        let mut missing_before = memory_page_state(true);
        missing_before.memory.tab = Tab::Accepted;
        missing_before.memory.panel = true;
        missing_before.memory.cursor = Some("cur".into());
        let mut cur_missing = synthetic_record("cur", RecordType::Decision, "Pilot");
        cur_missing.supersedes = Some("gone".into());
        missing_before.memory.records = vec![cur_missing];
        let rt_missing = render_memory_page(missing_before, 1320.0);
        assert!(rt_missing.find("mem-kept-before").is_some());
        assert!(has_text(
            &rt_missing,
            "Earlier item is no longer available."
        ));

        let mut forgotten_before = memory_page_state(true);
        forgotten_before.memory.tab = Tab::Accepted;
        forgotten_before.memory.panel = true;
        forgotten_before.memory.cursor = Some("cur".into());
        let mut dead = synthetic_record("dead", RecordType::Decision, "Pilot");
        dead.status = RecordStatus::Forgotten;
        dead.text = None;
        let mut cur_dead = synthetic_record("cur", RecordType::Decision, "Pilot");
        cur_dead.supersedes = Some("dead".into());
        forgotten_before.memory.records = vec![dead, cur_dead];
        let rt_dead = render_memory_page(forgotten_before, 1320.0);
        assert!(rt_dead.find("mem-kept-before").is_some());
        assert!(has_text(&rt_dead, "Earlier item was forgotten."));
    }

    #[test]
    fn kept_keyboard_edit_forget_and_narrow_390() {
        let mut state = memory_page_state(true);
        state.sidebar_open.set(false);
        state.memory.tab = Tab::Accepted;
        let mut d = synthetic_record("d1", RecordType::Decision, "Pilot");
        d.text = Some("Decision one".into());
        let mut c = synthetic_record("c1", RecordType::Commitment, "Pilot");
        c.text = Some("Plan one".into());
        let mut p = synthetic_record("p1", RecordType::Person, "Pilot");
        p.text = Some("Person one".into());
        state.memory.records = vec![p, c, d];
        let mut rt = render_memory_page(state, 390.0);
        rt.on_key = Some(super::super::on_key);
        let row_rect = page_rect(&rt, "mrow-d1");
        assert_eq!(row_rect[3], Size::MEMORY_KEPT_ROW);
        assert!(row_rect[0] + row_rect[2] <= 390.0);

        memory_key(&mut rt, Key::Down);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("d1"));
        memory_key(&mut rt, Key::Down);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("c1"));
        memory_key(&mut rt, Key::Down);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("p1"));
        memory_key(&mut rt, Key::Up);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("c1"));

        click_memory_key(&mut rt, "mrow-c1");
        assert!(rt.state.memory.panel);
        let panel_rect = page_rect(&rt, "memory-panel");
        assert!(panel_rect[0] + panel_rect[2] <= 390.0);

        click_memory_key(&mut rt, "mem-edit");
        assert!(rt.state.memory.editing);
        assert!(rt.find("mem-edit-save").is_some());
        click_memory_key(&mut rt, "mem-edit-cancel");
        assert!(!rt.state.memory.editing);

        click_memory_key(&mut rt, "mem-forget");
        assert!(matches!(rt.state.memory.ask, Some(Ask::Forget)));
        assert!(rt.find("mem-forget-go").is_some());
        click_memory_key(&mut rt, "mem-ask-cancel");
        assert!(rt.state.memory.ask.is_none());
    }
}
