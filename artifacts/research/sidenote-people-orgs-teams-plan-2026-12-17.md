# SideNote Unified Architecture & Execution Plan: People Recognition, Organizations, Teams, Projects, Persistent Chats & Full HTML Benchmark Parity

- **Status:** v2.1 — **APPROVED** (Neon Stage 1 → Yash Opus 5.5 Pass 1 → GPT-6.3 Astra Pass 2 → Yash Opus 5.5 Pass 3 Sign-Off; residual items B1–B4 resolved)
- **Date:** 2026-12-17
- **Repo Baseline:** `origin/main` at `cafa396f` (`fix(meeting): keep names and routing with the transcript they belong to (#1309)`)
- **Authoritative Precedence Chain (Conflicts Resolved Explicitly in §5):**
  1. **2026-12-06 Owner Overhaul** (`E:/Personal-Projects/reviews/hex-meetings-2026-12-06/ui-product-overhaul-spec.md`) for explicitly superseded UX decisions (`A1` Today/Diary unification, `B1` Notes on-demand inspector, anchored Chat sheet with Expand/Minimize, no full-width Ask scrim, hidden Ask on Settings, zero `"Hex"` leaks).
  2. **Round 5 Owner Picks 1–57 & Feature Contracts** (`owner-picks.md`, `design-round5-brief.md`, `ask-frame-contract.md`, `docs/companies.md`, `docs/areas.md`, `docs/architecture/adr-0001`, `adr-0007`).
  3. **Round 5 HTML Benchmarks** (`design-2026-11-30.html` — 136 `NX.F` + 16 `OLDP` frames, `i576-ask-mock.html`, `settings-mock-v3.html`).
- **Evidence Rung:** Rung 2 across the entire plan (every storage limit, lock, codec, relay domain, UI routing file, and benchmark frame verified directly against `origin/main` `cafa396f` and benchmark HTML sources; zero code or runtime tests run on this planning branch).

---

## 0. Executive Summary & Converged Feasibility Score

| Axis | v1 Draft Score (Opus / Astra) | v2 Converged Score | Why Score Moved (Blockers Eliminated) |
|---|---:|---:|---|
| **Storage, Sync & Relay Safety** | 4/10 (Opus 5 / Astra 3) | **9.0/10** | Eliminated `companies.json` tombstone wipe (new `organizations.json` + flattened `other` + mixed-version guard); flat depth-1 register keys with symmetric codecs; per-field registers prevent LWW lock clobbering (including split `project_core` / `project_instructions` / `project_pin`); fixed 64-bucket Chat sharding + multi-chunk `<=4 MiB` own-journal compaction (`0b`, preserving tombstones & `summary-edits` history) clears the 8,192-file `file_reads::entries` wall; per-bucket relay domains (`chats_00..3f`) respect the 32 MiB relay doc cap; canonical `UUIDv5` meeting keys & `PERSONAL_WORKSPACE_ID`. |
| **Identity Recognition & Undo/Split Safety** | 4/10 (Astra 4) | **9.0/10** | Suggestions & auto-links moved strictly to rebuildable `local/recognition.json` (zero sync ping-pong or `update_checked` conflicts); non-additive max-primary scoring eliminates false-positive inflation; suggestion-only launch (`2b`) before calibrated auto-link (`2d`); immutable merge redirects + expected post-op register versions in `GraphOpReceipt`; `person_id` stored inside `speaker-labels.json` bound to `Words` + diarization cluster fingerprint. |
| **Privacy & Scoped Runner Isolation** | 4/10 (Astra 4) | **9.0/10** | Mandatory runner session isolation gate (`5a`) keys `ask_session` by `(workspace_id, thread_id, scope_hash, runner, context_rev)`, fails closed on empty/unresolved scopes, restricts non-`AllMeetings` runners to an authorized meeting-ID allowlist, forks on scope change, blocks silent local→cloud fallback, and enforces full ADR-0007 `propose_chat_summary` gating. |
| **HTML Benchmark & UX Fidelity** | 6/10 (Astra 6) | **8.8/10** | Reconciled all 12 benchmark conflicts via explicit precedence chain; restored `Decisions` tab on Project workspace & `Companies` 4-tab contract; flagged 4 un-mocked new surfaces (Team workspace, extended Org tabs, Identity review drawer, Guided Split) for explicit mockup sign-off prior to UI dispatch; added all missing acceptance cases. |
| **3-Zone Seam, Perf & Slice Sizing** | 4/10 (Opus 5 / Astra 3) | **9.0/10** | Zero Zone 1 (`port`) edits; all slices genuinely `<=400` prod LOC with complete `expectedFiles` (including `src/ui/mod.rs`, `refresh.rs`, `edit_worker.rs`, `tools/linux-boundary-inventory.json`, `relay_preview/*`); dedicated `3.0` UI Routing Hub PR unblocks parallel `src/ui/`-only fast-CI lanes; background hydration preserves `<=300ms p95` launch and `#1195` idle CPU. |
| **Overall Converged Readiness** | **4.5/10 (Hold)** | **8.9/10 (Approved)** | All 8 Opus Pass 1 blockers, all 8 Astra Pass 2 P0 flaws, and all 4 Opus Pass 3 sign-off items (B1–B4) resolved architecturally. |

### 3-Line Threat Model (Given Up Front to Every Reviewer & Builder)
1. **Data loss / silent corruption:** Mixed-version synced devices (folder sync or relay) tombstoning unknown registers, whole-record LWW clobbering manual locks, dual-ownership split-brain, or exceeding the `8,192`-entry directory limit (`src/core/file_reads.rs:12,237`).
2. **Cross-scope privacy leak:** A warm Ask runner session (`src/core/ask_session.rs:411-438`) or unrestricted `meetings_dir` file access (`src/core/ask.rs:83-117`) leaking unrelated workspace/org/team/person meetings into a scoped Ask or Chat reply.
3. **False-positive identity corruption:** Correlated/quoted transcript signals, shared mailboxes, or swapped retranscription diarization clusters (`src/core/speaker_labels.rs`) silently attaching the wrong person or clobbering user edits.

---

## 1. Authoritative Codebase Invariants & 3-Zone Upstream Seam

1. **Storage Reality (`ADR-0001`, `ADR-0007`, `Cargo.toml`, `src/core/sync_state.rs`, `src/core/file_reads.rs`):**
   - `rusqlite` is **not** in `Cargo.toml`. All synced state lives in **immutable, device-owned v2 JSON journals** (`sync_state.rs`, blake3 checksummed).
   - **Hard runtime limits verified on `cafa396f`:**
     - **8,192 entries per directory** (`file_reads.rs:12,237`) — the binding constraint! Every `sync_state` commit writes a new file in `state/<device>/<store>/`, and `state/<device>/` itself is listed on read (`sync_state.rs:264,1350,1397`). Unbounded per-thread stores or automatic recognition commits would permanently break store readability!
     - **4 MiB per journal transaction** (`sync_state.rs:48`, `file_reads.rs:9`) — requires chunking bulk migrations into `<=500`-record batches.
     - **256 MiB per logical store** (`file_reads.rs:10-11`).
     - **Key depth:** `inflate` (`sync_state.rs:1250-1305`) supports depth-3 keys **only** for `tasks`; any other depth-3 key errors and is silently skipped (`sync_state.rs:526`). **Hard invariant: all new stores use flat depth-1 keys** (`prefix:id` or `prefix:id:subkey`) with explicit, symmetric `flatten`/`inflate` codecs.
   - **SQLite policy:** Never used as a source of truth (`ADR-0001`, `ADR-0007`). Local search uses the existing in-memory bigram `SearchIndex` (`src/core/search.rs` + `search/worker.rs`); an optional rebuildable, non-synced `local/index.sqlite` FTS5 cache is deferred until corpus queries outgrow `SearchIndex`.
2. **3-Zone Upstream Seam (`UPSTREAM_MANIFEST.toml` + `tools/check_upstream_seam.py`):**
   - **Zone 1 (`port`):** `crates/sidenote-asr/src`, `crates/sidenote-recorder/src` — **ZERO edits in this entire plan.** CI verifies port crates never import `sidenote::*`, `crate::core`, or `crate::ui`.
   - **Zone 2 (`interop`):** `src/core/recording_source`, `src/hex_engine`, `src/recorder` — read-only thin boundary. Participant/speaker cues cross into Zone 3 solely through a replaceable `ParticipantSignalSource` trait (`device/note-1282`).
   - **Zone 3 (`product`):** `src/core`, `src/ui`, `crates/meetings-domain` — **100% of People/Orgs/Teams/Projects/Chats logic and UI live here.**
   - **CI note (`.github/ci_changes.py`):** Pure `src/ui/` PRs trigger reduced shards (`full_rust=false`); any change to `tools/linux-boundary-inventory.json`, `src/core/`, or `crates/` triggers the full Rust matrix.
3. **ADR-0001 C1 Biometric Boundary:** Zero raw audio, acoustic embeddings, or voiceprint vectors ever enter synced `Person`, `Organization`, `Team`, `MeetingLink`, or `Chat` stores, relay payloads, exports, or MCP responses.

---

## 2. Unified Single-Owner Data Model & Sync-Safe Register Schema

### 2.1 Single-Owner Authority Table (Zero Dual-Ownership Split-Brain)

| Domain Data | Single Authoritative Store | Sync Scope | Derived Read Projections (Never Written Back) |
|---|---|---|---|
| **People, Teams, Memberships & Per-Field Locks** | `people/graph.json` (new v2 journal) | Synced (Folder + Relay domain `people_graph`) | People directory, Team roster, Company People tab, Memory/Search indexes |
| **Organizations (Multi-Domain)** | `organizations.json` (new v2 journal; `companies.json` frozen as legacy read-only input) | Synced (Folder + Relay domain `organizations`) | Organization directory & detail, Person org display chip |
| **User Meeting Confirmations, Dismissals & Team/Org Tags** | `people/meeting-links.json` (new v2 journal, keyed by `UUIDv5` meeting ID) | Synced (Folder + Relay domain `meeting_links`) | Meeting rail chips, Team/Org meeting rollups |
| **Project & Area Assignments for Meetings/Tasks** | Existing `projects.json` + `areas.rs` resolver (split additive registers `project_core:<id>`, `project_instructions:<id>`, `project_pin:<id>`) | Synced (existing) | Meeting project chip, Project workspace, Home grid *(never duplicated in `meeting-links.json`)* |
| **Speaker-to-Person Attribution** | Per-meeting `speaker-labels.json` (extended with `person_id` + `Words` & diarization cluster fingerprint) | Local to recording device (peers read-only, matches `speaker_labels.rs:251`) | Transcript display labels, Ask/Notes speaker prompt JSON |
| **Recognition Suggestions, Scores & Calibrated Auto-Links** | `local/recognition.json` (device-local cache) | **Local-only (NEVER synced)** | Inline suggestion chips, People suggestions drawer |
| **Persistent Chat Threads & Messages** | Fixed 64-bucket sharded v2 stores `chats/b-00.json`..`chats/b-3f.json` (inline v1 messages up to 1 MiB) | Synced (Folder + per-bucket Relay domains `chats_00..chats_3f` with 32 MiB guard, or gated when relay on) | Rebuildable `local/chats-index.json` directory cache, Sidebar `Chats` list, Search index |
| **Legacy Inputs (Frozen / Continuous Import)** | `companies.json`, `teams.json`, `local/ui.json` (`people_sides`, `people_companies`, `people_emails`), `<meeting>.json`, `all.json` | Existing (untouched for downgrade safety) | One-time idempotent migration (people/teams/orgs) + continuous legacy import (chats from older peers) |

### 2.2 Envelope, Flat Depth-1 Register Codecs & Forward Compatibility

Every new store root and every record struct obeys four mandatory contracts (built & proven in **Slice 0a** before any entity slice):
1. **Flat Depth-1 Keys Only:** Every register key is a single-element `Vec<String>` (`["<prefix>:<id>"]` or `["<prefix>:<id>:<subkey>"]`), matching `areas.rs`. Every store registers an explicit, symmetric `flatten` / `inflate` pair in `sync_state.rs`.
2. **Envelope & Workspace Ownership from Day 1:** Every new entity carries:
   - `schema_version: u16` (`1`; future `> 1` switches store to read-only `"Update Sidenote on this device"`)
   - `workspace_id: String` (canonical `UUIDv5` of the Personal workspace by default, ready for Multi-Workspace `G16` with zero rewrite)
   - `#[serde(default, flatten)] pub extra: BTreeMap<String, Value>` (64 KiB per-item cap so unknown fields survive round-trips across mixed versions!)
3. **Mixed-Version Write Guard (`area_version::ensure` pattern):** Each device publishes `state/<device>/graph-format.json` (`graph_format: 1`, `chat_format: 1`). Destructive migrations, merges, and new-store writes check active peers seen within 30 days (with explicit non-blocking read-only fallback and plain status notice if an un-updated peer is present).
4. **Canonical Meeting IDs (`UUIDv5`):** Never key synced meeting links by raw `<digits>-<digits>` folder names (which collide across devices, Opus Flaw #7). Key by `v5(NS_MEETING, "hex/" + device_id + "/" + folder)` using `crates/meetings-domain::ids`, adding a `Meeting.source_device_id` mapping from peer folder names to stable device IDs in Slice `1a`.

### 2.3 Per-Field Register Layout (Eliminating Whole-Record LWW Lock Clobbering)

Instead of storing all mutable attributes of a person in one LWW register (which allowed an offline alias edit to wipe an explicit org-clear lock — Astra P0), `people/graph.json` separates independently editable facets into atomic flat depth-1 registers:

- **`person_core:<person_id>`** → `{ schema_version, workspace_id, id, display_name, display_name_locked, role_title, notes, is_self, hidden, updated_at, extra }`
- **`person_org:<person_id>`** → `{ schema_version, workspace_id, org_id: Option<String>, cleared_manually: bool, locked: bool, authority: User|Migration|Roster, revision: String, updated_at }`
- **`person_side:<person_id>`** → `{ schema_version, workspace_id, side: Option<Side>, cleared_manually: bool, locked: bool, authority, revision, updated_at }`
- **`person_alias:<person_id>:<blake3_16>`** → `{ schema_version, workspace_id, value, normalized, source: User|Roster|Calendar|Import, active: bool, locked: bool, updated_at }`
- **`person_email:<person_id>:<blake3_16>`** → `{ schema_version, workspace_id, address_norm, source: User|Calendar|Import, primary: bool, active: bool, locked: bool, updated_at }`
- **`person_merge:<from_person_id>`** → `{ schema_version, workspace_id, into_person_id, op_id, created_at, active: bool }` *(immutable redirect register; read-time cycle-safe resolution unions aliases, emails, and memberships without destructively copying into the target!)*
- **`team:<team_id>`** → `{ schema_version, workspace_id, id, name, slug, org_id: Option<String>, description, instructions, color_token, archived, updated_at, extra }`
- **`membership:<team_id>:<person_id>`** → `{ schema_version, workspace_id, team_id, person_id, role: Lead|Member|Stakeholder|Guest, active: bool, locked: bool, source, updated_at }`
- **`graph_op:<op_id>`** → `{ schema_version, op_id, kind: MergePeople|SplitPerson|MigrateLegacy, label, device_id, created_at, expected_post_versions: BTreeMap<String, CompactionSafeVersion>, depends_on_ops: Vec<String>, local_backup_rel, backup_blake3, undone_at }` *(where `CompactionSafeVersion = (at, device, blake3(value))` — deliberately excluding `journal.id` so own-journal compaction never invalidates valid Undo receipts!)*

**Organizations (`organizations.json`, new store; `companies.json` frozen):**
- **`org:<org_id>`** → `{ schema_version, workspace_id, id, name, domains: Vec<String>, aliases: Vec<String>, kind: OwnOrg|Customer|Vendor|Partner|Other, notes, instructions, archived, updated_at, extra }`
- **`org_merge:<from_org_id>`** → `{ schema_version, workspace_id, into_org_id, op_id, active: bool }`
- **`org_op:<op_id>`** → guarded Undo receipt (expected post-op versions + backup checksum).

**Meeting Links (`people/meeting-links.json`, synced user-confirmed state only):**
- **`mlink_part:<meeting_uuid>:<person_id>`** → `{ schema_version, workspace_id, meeting_uuid, person_id, state: Confirmed|Dismissed, locked: bool, updated_at }`
- **`mlink_team:<meeting_uuid>:<team_id>`** → `{ schema_version, workspace_id, meeting_uuid, team_id, active: bool, updated_at }`
- **`mlink_org:<meeting_uuid>:<org_id>`** → `{ schema_version, workspace_id, meeting_uuid, org_id, active: bool, updated_at }`

**Projects Metadata (`projects.json`, split additive registers alongside existing `areas.rs`):**
- Split across three independent flat depth-1 registers so pinning a project offline never clobbers a concurrent `instructions` edit (safe because `Projects` already has `#[serde(flatten)] other: Map<String, Value>` at `src/core/tasks.rs:130`):
  - **`project_core:<project_id>`** → `{ schema_version, workspace_id, project_id, description, org_id, team_id, lead_person_id, member_person_ids, color_token, updated_at, extra }`
  - **`project_instructions:<project_id>`** → `{ schema_version, workspace_id, project_id, instructions, updated_at, extra }`
  - **`project_pin:<project_id>`** → `{ schema_version, workspace_id, project_id, pinned, pin_order, updated_at, extra }`

**Persistent Chats (Fixed 64-Bucket Sharded Stores `chats/b-00.json`..`chats/b-3f.json`):**
- Bucket selection: `bucket = blake3(thread_id)[0] & 0x3f` (fixed 64 directories under `state/<device>/chats/` — **permanently immune** to the 8,192 directory cap!).
- Inside `chats/b-XX.json`:
  - **`thread_meta:<thread_id>`** → `{ schema_version, workspace_id, id, title, title_source: Auto|User, scope: ChatScope, pinned, archived, deleted, promoted_from, forked_from_thread_id, forked_at_msg_id, created_at, updated_at, extra }`
  - **`msg:<thread_id>:<msg_id>`** → `{ schema_version, workspace_id, thread_id, msg_id, role: User|Assistant|ExternalSummary|Note, text: String (inline v1 up to 1 MiB; blobs deferred until a synced blob store exists), status: Complete|Failed|Stopped, provenance: { runner, model_reported, model_requested, effort, fallback, duration_ms, context_meeting_ids, context_capped, handoff_from_msg_id }, citations: Vec<{ meeting_id, at_ms }>, created_at, device_id }`
- **Rebuildable Directory Index:** `local/chats-index.json` (never synced; rebuilt asynchronously from `chats/b-00..3f.json` + continuous legacy import of `all.json`, `<meeting>.json`, `company-<hash>.json`, `live-<hash>.json` using deterministic `UUIDv5(NS_THREAD, legacy_key)` so legacy peers appending to old stores never lose messages!).

### 2.4 Compaction, Locking, Crash Recovery & Merge/Split Semantics

1. **Own-Journal Compaction (`Slice 0b`, Hard Prerequisite for High-Volume Stores):**
   - Each device compacts **only its own** `state/<device>/<store>/*.json` files when count exceeds `>= 512` files or `>= 32 MiB`:
     - Emits **multiple `<= 4 MiB` compacted chunk journals** (respecting `sync_state.rs:48`'s hard 4 MiB per-journal cap — never a single oversized snapshot!), carrying the winning register versions + full `sources` set.
     - **Preserves durable tombstones (`value: None`)** so compacted deletions stay deleted across peers, and **unions `summary-edits` history** (`View::merge` preserves history entries that can live only in losing registers).
     - Atomically writes + fsyncs **all** compacted chunks and verifies every chunk's blake3 checksum on read-back before unlinking superseded own-device journal files. Peer journals are **never** mutated.
     - Undo receipts compare compaction-invariant `(at, device, blake3(value))` rather than `journal.id`, so compaction never invalidates live Undo receipts.
2. **Crash-Safe Publication & Backup Cleanup (`src/platform/unix.rs:20-27`, `src/core/area_ops.rs:721-769`):**
   - On Unix, hard-link publication occurs before parent-dir `fsync`; if `fsync` returns an error, the journal may already be visible. **Rule:** On any publication error, re-read the store to check whether `op_id` landed before deleting `local/graph-ops/<op_id>/backup.json`! Capture legacy migration sources **once** into memory, hash + write backup + verify backup before opening the journal transaction.
3. **Strict Global Lock Order (Zero Deadlock / Zero Lock Inversion):**
   - Order: `meeting_delete::claim_write` → `speaker_labels::lock` → sorted `sync_state` store locks (alphabetical by store name) → relay lock (when relay active).
   - Never re-enter a locking `sync_state::update*` API inside a callback; keep `persistence::WRITES` strictly outside nested store calls.
4. **Relay Preview Integration (`src/core/relay_preview/shared.rs:20`, `src/core/tasks_v2.rs:258`):**
   - When relay is enabled, migration reads `teams.json` and `people.json` from the **relay merged view** plus `people_sides` / `people_companies` / `people_emails` from `local/ui.json`.
   - Preserve existing `Team.id`; derive missing team IDs with the existing `team_ids()` hash (`shared.rs`); route same-name distinct-ID teams to a merge suggestion rather than silently duplicating or merging.
   - Register relay CRDT domains (`people_graph`, `organizations`, `meeting_links`) in `relay_preview/shared.rs` in the same slice that enables writes; for Chats (`5b`), register **one relay domain per bucket (`chats_00..chats_3f`) with a per-bucket size guard** (respecting the 32 MiB relay document cap at `preflight.rs:5,120`) or explicitly gate chat writes when relay is active until per-bucket relay domains land.
5. **Reversible Merge & Guided Split Invariants:**
   - **Immutable Redirects:** `MergePeople(A → B)` writes `person_merge:A = { into: B, op_id, active: true }` + `graph_op:<op_id>` containing `expected_post_versions` for every touched register. Read-time `resolve_person_id` follows redirects with cycle detection (deterministic lexical min-ID tie-break if two offline devices simultaneously create `A→B` and `B→A`, surfacing a visible conflict banner to resolve!).
   - **Transitive Merge Guard:** If `A→B` and later `B→C`, undoing `A→B` refuses (`"Undo B→C first"`) because `depends_on_ops` / `expected_post_versions` changed.
   - **Atomic Referential Undo:** Never half-restore a redirect while leaving dependent registers changed; either every expected post-op register matches and restores atomically in one transaction, or Undo refuses cleanly with an explanation.
   - **Expired Backups (>10 local rolling backups):** UI explicitly labels Undo unavailable and offers **Guided Split** instead.
   - **Guided Split:** Lists contributions (meetings, aliases, emails, memberships) grouped by provenance/org; user selects which items move to a new/restored `PersonRecord`; preserves any post-merge manual edits on untouched items; publishes atomically without touching any immutable meeting summary or transcript file.

---

## 3. Better People Recognition & Revision-Safe Speaker Attribution

### 3.1 Replaceable `ParticipantSignalSource` Seam & Strictly Local Cache

All recognition runs off the UI thread on a background worker and writes **only** to `local/recognition.json` (skipping no-op writes via content hash so `corpus_watch` / `meeting_watch` never loops!).

```rust
pub trait ParticipantSignalSource: Send + Sync {
    fn source_id(&self) -> &'static str;
    fn extract(&self, meeting: &Meeting, ctx: &SignalContext) -> Vec<ParticipantSignal>;
}
```

Four strictly separated signal decisions (never conflated into one blob):
1. **Attendance** (who was in the meeting)
2. **Speaker-Turn Identity** (who spoke speaker label `sN` or seconds range `[a..=b]`)
3. **Mention** (who was talked *about* — e.g., `"Send it to priya@northwind.io"` is a **Mention**, NEVER speaker identity or attendance!)
4. **Affiliation** (Org / Team membership candidate)

Signal sources (Zone 3 adapters consuming Zone 2 read-only data):
- **`HexManifestSignalSource`**: Reads `manifest.json` `speakers[]` (`call_app | calendar | user`).
- **`CalendarAndImportSource`**: Reads explicit attendee metadata from local `manifest.json` / Granola CSV imports (zero cloud polling).
- **`TranscriptCueScanner`**: Pure Rust deterministic scanner excluding quoted speech (`"..."`, `"he said..."`, `"for example..."`), negation (`"I'm not Priya"`), and third-person mentions (`"send it to..."`). Never binds `"Thanks, Maya"` automatically to the next turn's speaker!
- **`SummaryAndTaskSource`**: Reads `summary.people`, task `owner`, and `to_settle.waits_on`.
- **`MarkdownRosterSource`**: Existing Git-ref Markdown roster (`Affiliations`), fixed so unconfigured roster never shows an orange page banner.
- **`TrackHintSource` (Hint Only)**: `track == "microphone"` is a **weak hint**, NEVER forced `is_self` (in-room guests speak into the owner's mic!).

### 3.2 Non-Additive Max-Primary Scoring & Conservative Launch Policy

**Rule:** Scores do **NOT** stack additively across weak correlated signals. The strongest single signal establishes the base ceiling; secondary signals from independent origins only break ties (`+5` max, capped below auto-link ceiling) or apply conflict penalties (`-30` if an incompatible org/speaker/name evidence exists).

| Decision / Signal | Base Ceiling | Auto-Link Eligible? | Guardrails |
|---|---:|:---:|---|
| Explicit user speaker binding (`speaker-labels.json` `person_id`) | **100** | Yes (Authoritative) | Locked; only user edit/reset changes it |
| Trusted speaker-bound personal identifier (unique verified email from `call_app`/`calendar` mapped to `sN`) | **95** | Yes *(only in Slice `2d` after calibration; zero conflicting signals)* | Rejects shared/role mailboxes (`info@`, `ops@`, `team@`, `support@`, `sales@`, `admin@`, `operations-*@` pattern + requires personal ownership verification) |
| Unique `call_app` / `calendar` full name (`>=2` tokens) | **85** | **No** (Suggest attendance/speaker) | Drops to `55` if `>=2` catalog people share full name |
| Transcript unquoted self-introduction on `sN` (`"Hi, I'm <Full Name>"`) | **78** | **No** (Suggest only) | First-name-only capped at `60` (manual picker only) |
| Confirmed roster / user alias | **80** | **No** (Suggest only) | Ambiguous alias (e.g., two `"Sam"`s) capped at `55` |
| Email domain → existing Organization | **78** | **No** (Suggest affiliation only) | Excludes 80+ freemail domains; contractors often use client domains, so **always requires confirmation** |
| Fuzzy name dedupe (Jaro-Winkler `>=0.92` / DL `<=1`, len `>=5`) | **76** (`MergePeople` suggestion class) | **No** (Never auto-merges) | Always routes to explicit Merge review card with side-by-side evidence |

**Action Bands (Zero Internal Contradictions):**
- **Authoritative / Calibrated Auto (`>=92`, margin `>=15`, eligible class only, Slice `2d`):** Quiet `AutoLinked` badge in local view with 1-click Unlink (which writes a revision-bound `Dismissed` tombstone).
- **`75..=100` (non-auto-eligible):** Surface as 1-click Suggestion chip (`Confirm` / `Pick other` / `Dismiss`).
- **`55..=74`:** Ranked inside the manual speaker/person picker dropdown only (no proactive nudge).
- **`< 55`:** Suppressed.
- **Always Require Explicit User Confirmation:** Person merges, organization assignment, team membership, task ownership changes, and transcript-only speaker identification.

### 3.3 Revision-Safe Inline Speaker Attribution (`src/core/speaker_labels.rs`, PR `#1309` Compatible)

Addressing Opus Flaw #6 + Astra P0 on `cafa396f`:
- **Single authority inside per-meeting `speaker-labels.json`:** Extend `Labels` (`schema: 2`, backward-compatible read of `schema: 1`) to store an optional `person_id: Option<String>` beside each whole-speaker and line-level label AND bind the file to `(meeting_uuid, words_fingerprint, diarization_cluster_fingerprint)`!
- **Why diarization fingerprint matters:** PR `#1309`'s `Words` hash intentionally excludes speaker labels — so retranscribing with swapped `s1`/`s2` clusters could preserve the `Words` hash while misattributing speakers. Including a hash of `(line_second, recorded_speaker_id)` invalidates stale speaker-person bindings cleanly when diarization clusters shift!
- **Handling `Them` safely:** Unnamed `s2` and `s3` both collapse to `Them` in `speakers.rs:148`. Therefore:
  - Clicking a line whose recorded speaker is raw `s2` resolves `s2`'s exact line seconds + raw speaker ID from the recorded baseline (or `Words` anchor) so naming `"Is s2 Priya?"` applies **only to `s2`'s lines** — NEVER to `s3` or every `Them`, including when `s2` and `s3` both start in the **same second**!
  - Extending `without_lines()` keeps whole-speaker `(name, person_id)` only when raw recorded speaker IDs match the new transcript's cluster map, and drops line-level overrides cleanly.
  - Peer-device meetings remain strictly read-only (`speaker_labels.rs:251`).

---

## 4. Scoped Ask Runner Isolation & Persistent Multi-Turn Chats (`ADR-0007` + Privacy Gate)

### 4.1 Mandatory Runner Isolation Contract (Slice `5a` — Must Ship Before ANY Scoped Ask UI)

Astra caught a critical vulnerability on `cafa396f`: `ask_all.rs:248-267` passes `ALL_KEY` to `ask_session.rs:411-438`, which reuses warm runner sessions across matching keys, and `ask.rs:83-117` grants read-only runners filesystem access to `meetings_dir` and peer directories.

**Hard Isolation Guarantees:**
1. **Session Keying:** Key every warm runner session in `ask_session.rs` by `(workspace_id, thread_id, scope_hash, runner_id, authorized_context_revision)`. Switching scope or workspace **never** reuses an existing warm process context.
2. **Fail-Closed Scope Resolution:** `AllMeetings` must be explicitly selected. Any `Meeting | Project | Team | Organization | Person` scope whose target is deleted, empty (0 meetings), unresolved, or outside the active workspace **fails closed** with empty context (or explicit `"No meetings in this scope yet"` notice) — NEVER falls back to `AllMeetings`.
3. **Bounded Runner Retrieval (No Unrestricted `meetings_dir` Exposure):** For non-`AllMeetings` scopes, runners do **not** receive raw directory access to `meetings_dir` / peer dirs. Instead, SideNote passes either (a) an isolated in-memory/temp read-only view containing **only** the authorized meeting IDs' transcripts/summaries, or (b) scoped MCP tool authorization enforcing `authorized_meeting_ids` allowlist on every `get_meeting` / `search_meetings` / transcript read.
4. **Scope Change = Thread Fork:** Changing scope on an existing Chat thread forks a new `ChatThread` (`forked_from_thread_id`, `forked_at_msg_id`) without automatically copying prior broader-scope assistant answers into the narrower scope's prompt context.
5. **No Silent Local → Cloud Fallback:** A thread started on a local model refuses automatic failover to a cloud runner without explicit user confirmation.
6. **Full `ADR-0007` `propose_chat_summary` MCP Contract:** Default-off (`config.features.chat_summaries = false`), `<= 16 KiB` summary cap, bounded arrays (`<= 25` items), 7-day content-hash deduplication returning existing proposal ID, workspace authorization check, always lands as `Pending` Proposal (exempt from Memory auto-accept!), and exactly-once acceptance creates an `ExternalSummary` message with client provenance.

### 4.2 Persistent Chat UX, Ask Promotion & Mid-Thread Handoffs

- **Anchored `640px` Chat Sheet + Expand/Minimize (`i576-ask-mock.html` + Dec 6 Overhaul):**
  - Sending from the floating Ask bar creates/appends to a `ChatThread` in `chats/b-XX.json` (auto-titled from first question, scoped to current page).
  - Opens in an anchored `640px` sheet (or popup in live meetings per `OP-52`, Q&A only, no transcript dump) with explicit **Expand to full-page Chat** (`NX.F["n-chat"]`) and **Minimize** (`NX.F["n-minimized"]`: keeps streaming in background; Ask pill shows `Answer ready · Open`, restores scroll position on reopen).
- **Sidebar `Projects | Chats` Switcher (`NX.F["n-sidebar"]`):**
  - Fixed 4-row height (`3 pinned/recent + All projects (N) / All chats (N)` at `28px` rows), zero vertical shift on flip, remembers choice in `UiPrefs`, flips instantly to `Chats` when full-page Chat opens, `Left`/`Right` keyboard + `Ctrl+Shift+L` + two-finger sideways swipe (tooltip-only hint, no Settings row).
- **Two-Level `Provider → Agent → Model → Effort` Picker (`NX.F["askpick-B1..B3"]`, `OP-35 B`, `OP-53`, `OP-56`):**
  - Provider mark beside Scope pill (`All notes`, `Project: ...`, `Team: ...`, `Org: ...`, `Person: ...`).
  - 3-row Ask options menu (`Scope`, `Model`, `Mode` — `OP-54`; no `Pause recording` / `Stop and save`).
  - Offline recovery panel for local models (`Try again` / `Use Auto`), per-answer `Copy | Retry (with model switch) | Settings`, and mid-thread handoff stamping per-message `provenance` + `handoff_from_msg_id` (passing last 12 messages, 4,000 chars each, strictly within the same authorized scope).
- **Export & CLI Parity (`ADR-0007`):** Per-thread or all-threads export as `meetings.chat.v1` JSON (importable) or Markdown with provenance front matter, in UI and via `sidenote --export-chats <folder>`.

---

## 5. Benchmark Conflict Resolutions & Complete HTML Gap Inventory

### 5.1 Explicit Resolution of All 12 Benchmark Conflicts

| # | Conflict Between Sources | Authoritative Resolution |
|---|---|---|
| **C1** | Old `Home` + separate `Diary` (`design-2026-11-30.html`) vs Dec 6 Overhaul `A1` | **Unified Today / Diary home (`A1`):** Compact `Daily brief` + `Needs you` + `Active projects` 3-card grid at top (collapsing cleanly on quiet days so yesterday's Diary entries appear immediately below); eliminates duplicate sidebar entry and resolves Slice 4 vs Slice 7 collision. |
| **C2** | `Meetings` + `Annotations` in Ask mock vs `OP-33` | **Unified `Notes` navigation (`OP-33`):** Holds meetings, personal notes, and annotations in one timeline; retain meeting-specific wording inside recording/meeting controls. |
| **C3** | 5 primary tabs on People vs `people-tp` | **3 tabs (`Everyone | Our team | External`)** per `people-tp`, single-row toolbar with multi-factor `Group:` dropdown (`Team`, `Organization`, `Last seen`, `Tasks`, `Meetings`, `None`) + contextual `Teams` & `Organizations` access. |
| **C4** | 8 Organization tabs vs `docs/companies.md` contract | **Preserve exact 4-tab contract (`Overview | People | Meetings | Decisions`)** in Slice `3b`. Additional tabs (`Teams`, `Projects`, `Memory`, `Chats`) are deferred to an explicitly owner-approved mockup before implementation. |
| **C5** | Sidebar `Projects | Chats` switch vs `docs/areas.md` 6 active Areas | Sidebar shows top 3 active/pinned Projects + `All projects (N)`; `All projects` opens the **Projects & Areas Directory** preserving full Area grouping, inactive work, `Review migration`, and `Undo change`. |
| **C6** | Flat 44px project rows vs full `projectsFrame` HTML | Restore full area-grouped cards with project icons/color dots, activity bars, status, next action, overdue indicators, avatars, and `No area` handling. |
| **C7** | 6 Project detail tabs in v1 draft vs final `projectFrame` HTML | **Ship `Overview | Meetings | Tasks | Decisions`** (adding `Decisions` which v1 missed!) plus `Memory` & `Chats` scoped drawer/tabs (with `People` avatar stack clickable in header). |
| **C8** | "Quiet after 30 days" vs `docs/areas.md` activity rule | Preserve `areas.rs` activity definition: open effective task OR linked meeting in past 30 days OR running linked Ask/router job. |
| **C9** | Immediate full-page Send vs Dec 6 anchored Chat sheet | **Anchored `640px` Chat sheet** with explicit **Expand to full-page Chat** and **Minimize**; live Q&A stays in its popup (`OP-52`) and reopens there. |
| **C10** | 5-row Ask options menu vs `OP-54` | Strictly **3 rows (`Scope`, `Model`, `Mode`)**; recording controls remain exclusively on the animated wave logo (pause/resume) and timer menu (`live-f2b-timer-menu`). |
| **C11** | Full-width 120px bottom scrim vs Dec 6 `§1B.2` | **Zero full-width bottom fade curtain** (enforced by `ask_switch_tests.rs:4446`); localized `640px` pill halo only, clamped to primary content column. |
| **C12** | Flat Ask model list vs `OP-35 B` / Dec 6 picker | **Two-level `Provider → Agent → Model → Effort` picker** (`askpick-B1..B3`), provider mark beside Scope (`OP-53`/`OP-56`), offline recovery, and per-answer `Retry`. |

> **4 New Surfaces Requiring Owner-Approved Mockups Before UI Implementation:**
> 1. **Team Workspace** (`Overview | Members | Meetings | Tasks | Decisions`) — no Round 5 HTML frame exists.
> 2. **Extended Organization Tabs** (if expanding beyond `docs/companies.md`'s 4 tabs).
> 3. **Identity Suggestions Review Drawer** (People page collapsible review queue).
> 4. **Guided Split Person Dialog** (contribution checkboxes + preview + confirm).

### 5.2 Complete HTML Benchmark Gap Inventory (Nothing Omitted)

| ID | Feature / Frame(s) | Current `cafa396f` State | Target Slice |
|---|---|---|---|
| **G1** | People Graph, Stable IDs, Multi-Signal Recognition & Reversible Merge/Split (`people-tp`, `ADR-0001`, `#430`) | Ephemeral name-string projection; no UUIDs, no merge/split, no multi-signal scorer | `0a`, `0b`, `1a`–`1d`, `2b`, `2d` |
| **G2** | Revision-Safe Inline Speaker Attribution (`meeting-transcript`, `speaker_labels.rs`) | Plain-text rename suggesting same-meeting speakers only; no `person_id` or diarization cluster guard | `2a`, `2c` |
| **G3** | People Toolbar, Multi-Factor Grouping & Blended `372px` Pane (`people-tp`, `UI-5`, `OP-29`/`36`) | Row-2 toolbar wrap; full-width bordered `Show more` pills; single `Group: Team` | `3a` |
| **G4** | Multi-Domain Organizations & Dedicated Team Workspaces (`companies.rs`, `teams.rs`, `OLDP.team`) | Single-domain `companies.json`; un-journaled editor-only `teams.json` | `1c`, `3b`, `3c` |
| **G5** | Projects & Areas Directory, Project Workspace (`Overview/Meetings/Tasks/Decisions`) & Home `Active projects` Grid (`projectsFrame`, `projectFrame`, `dashFrame`) | Sidebar filters meetings only; no directory or project workspace; empty lower Home | `1e`, `4a`, `4b`, `4c` |
| **G6** | Sidebar `Projects | Chats` Switcher + Two-Finger Swipe + `Ctrl+Shift+L` (`n-sidebar`, `i576-ask-mock.html`) | Static sidebar; no `Projects | Chats` toggle | `3.0`, `4c` |
| **G7** | Runner-Isolated Scoped Ask & Persistent Multi-Turn Chats (`n-chat`, `n-minimized`, `live-f3-chat`, `ADR-0007`) | Single flat array per meeting/all/company; shared `ALL_KEY` runner session; no full-page Chat, Minimize scroll-restore, export, or `propose_chat_summary` | `5a`–`5e` |
| **G8** | Ask Bar Hygiene, Two-Level Model Picker, Saved-Prompt Editing & Provider Marks (`ask-focus`, `askpick-B1..B3`, `n-prompts`, `OP-35/53/56`) | Quick chips truncate; flat model list; Generate pill collides with focused Ask; *(Note: `widgets::toast` already wraps `kit::toast` at `src/ui/widgets.rs:771`, only dynamic bottom offset above Ask remains!)* | `5d`, `6b` |
| **G9** | P0 Visual Fixes: Transcript Unwrap, Live Wave/Timer Menu/Reduced-Motion, Paused vs Completed, Hex Copy Purge (`meeting-transcript`, `live-f1..f6`, `live-f2b-timer-menu`, `n-status`, `UI-1`, `UI-2`) | Transcript boxed in `p.card` with 0px top pad + 44px `Go to time`; white `Generate notes`; `05a` hides Ask; `"Hex"` copy leaks | `6a`, `6b` *(Ready Now!)* |
| **G10** | Memory Parity: Ghost Loader, `Accepted` Deck, Forced Layouts, Matrix Inspector & Multi-Select, Ledger, Scoped Rollups (`mc-deck`, `mc-matrix-multi`, `mc-ledger`, `mc-forced`, `UI-4a/4b`) | Ghost `"Loading Memory..."`; blank `Accepted + Deck`; top pushdown bulk bar; truncated Ledger buttons; no Matrix inspector | `6c`, `6d` *(Ready Now!)* |
| **G11** | Unified `Notes` Surface (`Meetings→Notes`), `+ New note`, Personal Notes `/` Menu & Annotation Filmstrip/Blocks + Add-to-Memory (`notes-list`, `pnote`, `pnote-insert`, `anote-film`, `anote-blocks`, `anote-mem`, `OP-33`, `OP-42`) | Sidebar says `Meetings` / `+ New meeting`; list missing `All|Mine|With others|Shared` + inline filters; Personal notes `/` & `anote-mem` partial | `7a`, `7b` |
| **G12** | Unified Today/Diary Home (`A1`) & Notes On-Demand Inspector (`B1`) | Empty lower Home & empty persistent Notes right sidebar | `4c`, `7a` |
| **G13** | Tasks 2-Row Shelf, `Group: Due date`, Status Color+Icon & 2-Col Inspector (`tasks-AA`, `tasks-menu`, `OP-4/5`, `§1C`) | 5-row header; duplicate `[Me] Me`; overflowing `Due` pill; unstyled Subtasks | `7c` |
| **G14** | Dual-Column `Ctrl+K` Palette extending `src/ui/finder.rs` (`§Phase 2.5`) | Single-column `finder.rs` searching meetings/tasks only | `8a` |
| **G15** | Settings Overhaul (`src/ui/hex/settings.rs`), 49-Key Reachability Proofs, 1-Click Agent Plugin, 3-Tile Appearance, Two Logo Cuts & `logo_accent` (`5-48`, `set-dark`, `app-dark`, `logo-t9/t10`, `OP-49/50`) | `"Meetings"` + `"Hex"` copy; raw test flags top-level; no `Your work` sub-pages, 1-click MCP/skills UI, or JSON custom themes | `8b`, `8c` |
| **G16** | Multi-Workspace Switcher (`Personal | Work | Team`) (`OLDP.solo`, `device/note-911`, `ADR-0001`) | Single implicit workspace (though `workspace_id` envelope ships in Slice `0a`!) | `8d` |
| **G17** | Sub-Second Startup (`<=300ms p95`) & Heavy-Corpus Virtualization (`#760`, `#174`, `§1D`) | Synchronous `core::scan()` + `CompanyUi::load` in `State::new` (`src/ui/mod.rs:751,786`) | Parallel Perf Track |

---

## 6. Sub-Sliced Zero-Conflict Execution Plan (Every Slice ≤400 Production LOC)

All slices respect `style_guard.py` (zero raw hex / direct `rune_kit` allowance on new UI files), update `tools/linux-boundary-inventory.json` whenever file-read/spawn call sites move, and never run blocking I/O or graph queries during view builds (`GraphSnapshot` built on the background refresh worker and borrowed via `Arc`).

| Phase / Slice | Deliverable (≤400 Prod LOC) | Exact `expectedFiles` | Depends On | Key Gate / Test Suite |
|---|---|---|---|---|
| **0a** | **Store Safety, `PERSONAL_WORKSPACE_ID` & Mixed-Version Guard:** Wire `crates/meetings-domain` IDs/envelopes + define canonical `PERSONAL_WORKSPACE_ID` (`UUIDv5`); flat depth-1 symmetric `flatten`/`inflate` codecs in `sync_state.rs`; `extra` preservation; `graph-format.json` mixed-version guard (`area_version` pattern). | `Cargo.toml`, `Cargo.lock`, `crates/meetings-domain/src/{entity.rs,chat.rs,ids.rs,lib.rs}`, `src/core/sync_state.rs`, `src/core/graph_version.rs` (new), `src/core/mod.rs`, `tools/linux-boundary-inventory.json` | **None (Ready Now!)** | Mixed-version round-trip + unknown-key survival + shuffled replay property tests + `prove_linux_boundaries.py` |
| **0b** | **Multi-Chunk Own-Journal Compaction & Crash-Safe Flush Guard:** Compact own-device journals at `>=512` files / `>=32 MiB` into multiple `<=4 MiB` chunks preserving tombstones & `summary-edits` history (verify all chunks before unlinking); compaction-safe `(at, device, blake3(value))` version checks; re-read `op_id` before backup cleanup (`unix.rs` / `area_ops.rs`); sorted lock-order helper. | `src/core/sync_state.rs`, `src/core/area_ops.rs`, `src/core/store_io.rs`, `tools/linux-boundary-inventory.json` | `0a` | Crash-interrupt tests (before/after link & dir fsync) + 1,000-tx multi-chunk compaction soak + tombstone/history preservation |
| **1a** | **People & Team Per-Field Registers + `GraphSnapshot`:** Register `people/graph.json` and `people/meeting-links.json` in `sync_state.rs`; per-field flat depth-1 registers (`person_core/org/side/alias/email`, `team:*`, `membership:*`), `UUIDv5` meeting keys + `source_device_id` map; read-only `Arc<GraphSnapshot>` built off UI thread. | `src/core/graph/{mod.rs,records.rs,snapshot.rs,tests.rs}`, `src/core/sync_state.rs`, `src/core/meetings.rs` (peer `source_device_id`), `src/core/mod.rs` | `0a`, `0b` | Concurrent per-field LWW lock-preservation property tests (alias edit never wipes org lock) |
| **1c** | **Multi-Domain Organizations Store:** New `organizations.json` (`org:*`, `org_merge:*`, `org_op:*`, `domains: Vec<String>`, `instructions`, `kind`); freeze `companies.json` as read-only legacy input; register in `sync_state.rs`. | `src/core/orgs/{mod.rs,tests.rs}`, `src/core/companies.rs` (read-only shim), `src/core/sync_state.rs`, `src/core/mod.rs` | `0a`, `1a` | Old `Companies` edit cannot tombstone new `organizations.json`; multi-domain merge + Undo |
| **1b** | **Idempotent Legacy + Relay Migration (`<=500`-item chunks):** Migrate `companies.json` → `organizations.json`, `teams.json` (relay view when active, preserving `Team.id` / `team_ids()`), `local/ui.json` (`people_sides`, `people_companies`, `people_emails`) → `people/graph.json`; capture-once checksummed backup; register relay domains (`people_graph`, `organizations`, `meeting_links`). | `src/core/graph/migrate.rs`, `src/core/orgs/migrate.rs`, `src/core/tasks_v2.rs`, `src/core/relay_preview/{shared.rs,migration.rs}` | `1a`, `1c` | Interrupted-migration double-restart idempotence + relay-active migration tests |
| **1d** | **Immutable Merge Redirects, Guarded Undo & Guided Split:** `person_merge:*` cycle-safe read resolution, `GraphOpReceipt` with compaction-safe `expected_post_versions`, transitive-merge Undo refusal, atomic referential Undo, Guided Split preserving post-merge edits. | `src/core/graph/{merge_split.rs,undo_tests.rs}` | `1a`, `1b` | Property tests: `A→B→C` transitive, `A→B`/`B→A` concurrent cycle, partial Split, stale Undo, post-compaction Undo |
| **1e** | **Split Project Metadata Registers (`project_core:*`, `project_instructions:*`, `project_pin:*`):** Additive split registers in `projects.json` using `PERSONAL_WORKSPACE_ID` from `0a` so offline pinning never clobbers concurrent `instructions` edits; worker snapshot projection. | `src/core/areas.rs`, `src/core/project_meta.rs` (new), `src/core/mod.rs` | `0a` | Old `Projects` round-trip preservation + concurrent pin vs instructions LWW test + `areas_proof` |
| **2a** | **Revision-Safe `person_id` in `speaker-labels.json`:** Extend `Labels` (`schema: 2`) with `person_id` + `(meeting_uuid, words_fingerprint, diarization_cluster_fingerprint)`; extend `without_lines()`; keep peers read-only. | `src/core/speaker_labels.rs`, `src/core/speakers.rs`, `src/core/retranscribe.rs`, `src/core/retranscribe_tests.rs` | `1a` | Swapped-diarization-cluster invalidation + retranscribe/restore atomicity tests |
| **2b** | **Device-Local Recognition Engine (Suggestion-Only Mode):** `ParticipantSignalSource` seam (`HexManifest`, `CalendarImport`, `TranscriptCue`, `SummaryTask`, `MarkdownRoster`, `TrackHint`); non-additive max-primary scorer; `local/recognition.json` (no-op write skip); silence unconfigured roster banner. | `src/core/recognition/{mod.rs,sources.rs,scorer.rs,denylists.rs,tests.rs}`, `src/core/people.rs` | `1a`, `2a` | Golden false-positive suite (quoted self-intro, shared mailbox, contractors, mic guest, multilingual) |
| **2c** | **Ranked Speaker-to-Person Picker UI & Meeting Rail Chip:** Upgrade `speaker_names.rs` with top-3 ranked `PersonRecord` picker + directory search + `+ Create person` + `sN`-scoped exact-seconds binding; subtle suggestion chip in `reading.rs`. | `src/ui/meeting/speaker_names.rs`, `src/ui/meeting/reading.rs` | `2a`, `2b` | Offscreen `1320x820` & `390x780` light/dark renders + `s2` vs `s3` non-collision test |
| **2d** | **Calibrated Auto-Link Gate:** Enable `AutoLinked` strictly for verified personal speaker-bound identifiers (`>=92`, margin `>=15`, zero conflict) with 1-click Unlink dismissal, gated on measured precision on corpus fixtures. | `src/core/recognition/apply.rs`, `src/core/recognition/calibration_tests.rs` | `2b`, `2c` | Precision/recall golden gate + locked-field immutability proof |
| **3.0** | **UI Routing Hub PR (Unblocks Parallel UI Lanes):** Wire `Arc<GraphSnapshot>` + `ChatsIndex` into background `refresh.rs` (post-first-frame!), `edit_worker.rs`, `State` (`mod.rs`), and `nav.rs` routes (`Page::TeamDetail`, `Page::Projects`, `Page::ProjectDetail`, `Page::Chats`) with clean placeholder/gated views. | `src/ui/mod.rs`, `src/ui/nav.rs`, `src/ui/refresh.rs`, `src/ui/edit_worker.rs`, `tools/linux-boundary-inventory.json` | `1a`, `1c`, `1e` | Startup perf check (zero sync constructor I/O) + Linux boundary inventory + nav tests |
| **3a** | **People Directory & Blended `372px` Pane (`src/ui/`-only):** Single toolbar row, multi-factor `Group:`, uppercase micro-caps headers, quiet inline `Show N more`, blended pane with Merge/Split & Suggestions drawer *(after mockup)*. | `src/ui/people.rs`, `src/ui/people/pane.rs`, `src/ui/people/pane_tests.rs`, `src/ui/review_scenes/tasks_people.rs` | `3.0`, `1d`, `2b` | `style_guard.py`, `people::tear_model_tests`, `snap-set` light/dark `1320`/`390` |
| **3b** | **Organizations Workspace (`src/ui/`-only):** Upgrade `ui/companies.rs` to `organizations.json` multi-domain chips, instructions editor, guarded Merge/Undo, preserving exact 4-tab contract (`Overview | People | Meetings | Decisions`). | `src/ui/companies.rs` | `3.0`, `1c` | Existing 40 company renders + `verify_companies.py` + `style_guard.py` |
| **3c** | **Team Workspace (`src/ui/`-only, gated on Team mockup):** Dedicated Team view (`Overview | Members | Meetings | Tasks | Decisions`), canonical Person member picker with roles (`Lead/Member/Stakeholder`), Org parent link. | `src/ui/teams.rs`, `src/ui/review_scenes/tasks_people.rs` | `3.0`, `1a`, Mockup | `style_guard.py`, offscreen light/dark `1320`/`390` renders |
| **4a** | **Projects & Areas Directory (`src/ui/`-only):** `projectsFrame` parity (Area-grouped cards, project icons, activity bars, status, next action, overdue state, `No area`, merge banner, `Active/Quiet/All`, Areas migration & Undo). | `src/ui/projects_page.rs` (new), `src/ui/area.rs`, `src/ui/project.rs` | `3.0`, `1e` | `style_guard.py`, `areas_proof` + offscreen light/dark `1320`/`390` renders |
| **4b** | **Project Detail Workspace (`src/ui/`-only):** `projectFrame` parity (`Overview | Meetings | Tasks | Decisions` tabs, editable `ProjectMeta.instructions`, Decided/Still open/Conflicts citations, participant avatars, quick meeting assignment). | `src/ui/project_workspace.rs` (new), `src/ui/project.rs` | `3.0`, `1e`, `4a` | `style_guard.py`, offscreen light/dark `1320`/`390` renders |
| **4c** | **Unified Today/Diary Home + `Active projects` Grid + Sidebar `Projects \| Chats` Switch (`src/ui/`-only):** Implement `A1` Today/Diary home with 3-card `Active projects` grid & fixed 4-row `Projects | Chats` sidebar switch (`Ctrl+Shift+L` + two-finger swipe). | `src/ui/home.rs`, `src/ui/nav.rs`, `src/ui/diary.rs` | `3.0`, `4a` | Zero-layout-shift sidebar test + light/dark Home renders |
| **5a** | **Scoped Retrieval & Runner Session Isolation (Privacy Gate):** Key `ask_session.rs` by `(workspace, thread, scope_hash, runner, context_rev)`; fail-closed `ScopedContextBuilder`; bounded meeting-ID runner allowlist (no raw `meetings_dir`); block silent local→cloud fallback. | `src/core/ask_scope.rs` (new), `src/core/ask_all.rs`, `src/core/ask_session.rs`, `src/core/ask.rs` | `1a`, `1c`, `1e` | **Canary privacy suite:** unrelated scopes seeded with canary tokens across warm sessions, retries, empty scopes |
| **5b** | **Fixed-Bucket Persistent Chat Store & Continuous Legacy Import:** 64-bucket `chats/b-00..3f.json` (inline v1 messages `<=1 MiB`), rebuildable `local/chats-index.json`, deterministic `UUIDv5` continuous legacy import from `all.json` / `<meeting>.json` / `company-*` / `live-*`, per-bucket relay domains `chats_00..chats_3f` with 32 MiB doc cap guard (or explicit relay gate). | `src/core/chat_store.rs` (new), `src/core/persistence.rs`, `src/core/sync_state.rs`, `src/core/relay_preview/shared.rs` | `0a`, `0b`, `5a` | Migration preservation (IDs, ticks, provenance, hashed scopes) + crash/compaction + relay 32 MiB cap tests |
| **5c** | **Anchored Chat Sheet, Full-Page Chat Workspace & Minimize/Expand:** Implement `i576-ask-mock.html` anchored `640px` sheet, Expand to `n-chat`, Minimize to `n-minimized` (`Answer ready` + scroll restoration), live Q&A popup (`OP-52`), Chats directory (`All chats`). | `src/ui/chats.rs` (new), `src/ui/ask.rs`, `src/ui/review_scenes/ask.rs` | `3.0`, `5b` | `ask::dock_tests`, `ask_switch_tests`, `1320`/`390`/`360x480` light/dark renders |
| **5d** | **Two-Level Model Picker, Mid-Thread Handoff & Scope Forking:** `askpick-B1..B3` (`Provider → Agent → Model → Effort`), provider marks (`OP-53`), offline recovery, per-answer Retry, mid-thread handoff provenance, scope-change thread fork, saved-prompt editing. | `src/ui/ask_settings.rs`, `src/ui/ask.rs`, `src/ui/prompt_library.rs` | `5c` | Handoff provenance test + scope-fork isolation test + `askpick` renders |
| **5e** | **Chat Export (`--export-chats`) & Gated MCP Tools:** `meetings.chat.v1` JSON/MD export & import, `--export-chats` CLI, org/team/project/person/chat MCP read tools, full ADR-0007 `propose_chat_summary` (`features.chat_summaries` default off, 16 KiB, 7-day dedupe, pending Proposal). | `src/core/chat_export.rs` (new), `src/core/agent_tools.rs`, `src/core/config.rs`, `src/main.rs` | `5b`, `5a` | `mcp-smoke.py`, export/import round-trip, 7-day dedupe & default-off gating tests |
| **6a–6d** | **Parallel P0 Visual & Memory Parity (Ready Now!):** `6a` Transcript unwrap (`src/ui/meeting.rs`); `6b` Live controls, `Your notes` unwrap, Ask quick chips & dynamic toast offset, Hex copy purge (`live.rs`, `recording_control.rs`, `meeting_delete.rs`, `notes_status.rs`, `ask.rs`); `6c` Memory Deck & ghost-loader (`src/ui/memory.rs`, `src/ui/memory/{landing,layout,deck}.rs`); `6d` Memory Matrix inspector, Ledger & floating bulk bar (`src/ui/memory/{matrix,ledger,bulk}.rs`). *(Leaves `reading.rs` to `2c`!)* | Disjoint `src/ui/` files listed above | **None (Ready Now!)** | `style_guard.py`, `tear_model_tests`, `snap-set` light/dark `1320`/`390` |
| **7a–7c** | **Unified Notes (`Meetings→Notes`), Personal Notes, Annotations & Tasks Polish:** `7a` Notes list + on-demand inspector (`B1`); `7b` Personal note `/` menu + Annotation Filmstrip/Blocks + `anote-mem`; `7c` Tasks 2-row shelf + 2-col inspector (`§1C`). | `src/ui/list.rs`, `src/ui/annotations/**`, `src/ui/tasks.rs`, `src/ui/tasks_board.rs` | `4c` | Offscreen light/dark renders + Tasks & Notes interaction tests |
| **8a–8d** | **Dual-Column `Ctrl+K`, Settings Overhaul, Themes & Workspaces:** `8a` Dual-column `src/ui/finder.rs`; `8b` `src/ui/hex/settings.rs` + `tools/settings-reachability.py` (49-key proofs) + 1-click MCP setup (`ui/mcp_connect.rs`); `8c` 3-tile Appearance + JSON custom themes + two logo cuts & `logo_accent`; `8d` Multi-Workspace switcher (`src/core/workspaces.rs`). | `src/ui/finder.rs`, `src/ui/hex/settings.rs`, `src/ui/mcp_connect.rs`, `src/ui/theme.rs`, `src/core/workspaces.rs`, `tools/settings-reachability.py` | `5c`, `7a` | 49-key Settings reachability suite + contrast checks (`OP-50`) + workspace isolation tests |

---

## 7. Ready-to-Launch Worker Briefs (Immediate Next Wave)

Three zero-conflict lanes can launch **immediately** on `origin/main` (`cafa396f`): **Slice 0a** (core foundation), and **Slices 6a + 6c** (P0 UI parity, fast `src/ui/`-only CI shards). **Slice 1e** launches immediately after `0a` merges (both touch `src/core/mod.rs` and `1e` consumes `0a`'s `PERSONAL_WORKSPACE_ID`). Below are ready-to-dispatch briefs for the core sequence (`0a`, `0b`, `1a`, `1e`, `2a`, `3.0`, `5a`):

### Worker Brief — Slice 0a: Store Safety, `PERSONAL_WORKSPACE_ID`, Flat Codecs & Mixed-Version Guard
- **Base:** `origin/main` (`cafa396f`) | **Worktree:** `<repo>/.worktrees/slice-0a-store-safety` | **Budget:** `<= 350` prod LOC.
- **Files:** `Cargo.toml`, `Cargo.lock`, `crates/meetings-domain/src/{entity.rs,chat.rs,ids.rs,lib.rs}`, `src/core/sync_state.rs`, `src/core/graph_version.rs` (new), `src/core/mod.rs`, `tools/linux-boundary-inventory.json`.
- **Requirements:**
  1. Wire `meetings-domain = { path = "crates/meetings-domain" }` into root `Cargo.toml`; define canonical `PERSONAL_WORKSPACE_ID: Id<Workspace>` (`UUIDv5`) constant in `crates/meetings-domain/src/ids.rs`; extend `ChatScope` in `chat.rs` with `Team`, `Organization`, `Person` variants (`SCHEMA = 2` with lossless `upgrade(1, data)`).
  2. Add explicit, symmetric depth-1 register `flatten` / `inflate` helpers in `src/core/sync_state.rs` (never rely on depth-3 outside `tasks`), preserving unknown `extra` fields (64 KiB cap) on round-trip.
  3. Add `src/core/graph_version.rs` modelled on `src/core/area_version.rs:103` (`state/<device>/graph-format.json`, 30-day peer check, read-only fallback on newer schema) and update `tools/linux-boundary-inventory.json`.
  4. **Never** modify `crates/sidenote-asr` or `crates/sidenote-recorder`.
- **Verification:** `cargo fmt --all --check`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, `python3 tools/check_upstream_seam.py`, `python3 tools/prove_linux_boundaries.py`; CI tests proving old-reader unknown-key survival, symmetric codec round-trip, shuffled journal replay, and mixed-version write refusal.

### Worker Brief — Slice 0b: Multi-Chunk Own-Journal Compaction & Crash-Safe Flush Guard
- **Base:** Slice `0a` | **Budget:** `<= 320` prod LOC.
- **Files:** `src/core/sync_state.rs`, `src/core/area_ops.rs`, `src/core/store_io.rs`, `tools/linux-boundary-inventory.json`.
- **Requirements:**
  1. Implement own-device journal compaction in `sync_state.rs` when own journal count `>= 512` or `>= 32 MiB`: emit **multiple `<= 4 MiB` compacted chunk journals** (respecting `sync_state.rs:48`), preserve durable tombstones (`value: None`), union `summary-edits` history (`View::merge`), fsync + verify blake3 on **all** chunks before unlinking superseded own journals, never touch peer files.
  2. Expose compaction-safe register version comparison `(at, device, blake3(value))` (excluding `journal.id`) for Undo receipts.
  3. Fix Unix publication error cleanup in `area_ops.rs:721-769` (and shared helper for graph ops): on publication error, re-read store for `op_id` before removing backup.
  4. Add deterministic sorted multi-store lock acquisition helper (`lock_stores_sorted`) enforcing global lock order.
- **Verification:** Crash-injection tests (interrupt before/after link & dir fsync), 1,000-tx multi-chunk compaction soak verifying `< 512` files, preserved tombstones/summary-edits history & identical merged view, `python3 tools/prove_linux_boundaries.py`.

### Worker Brief — Slice 1e: Split Project Metadata Registers (Launches After `0a`)
- **Base:** Slice `0a` | **Worktree:** `<repo>/.worktrees/slice-1e-project-meta` | **Budget:** `<= 280` prod LOC.
- **Files:** `src/core/areas.rs`, `src/core/project_meta.rs` (new), `src/core/mod.rs`.
- **Requirements:**
  1. Add three independent flat depth-1 registers inside existing `projects.json` (using `PERSONAL_WORKSPACE_ID` from `0a` and `Projects.other` preservation): `project_core:<id>` (`description`, `org_id`, `team_id`, `lead_person_id`, `member_person_ids`, `color_token`), `project_instructions:<id>` (`instructions`), and `project_pin:<id>` (`pinned`, `pin_order`).
  2. Expose read projection in `areas::Catalog` and validated atomic update helpers; zero UI changes in this PR.
- **Verification:** Tests proving old `Projects` reader round-trips all 3 registers untouched, concurrent offline pin + instructions edit never clobber each other, future schema quarantines cleanly, `cargo test --workspace --locked` on CI.

### Worker Brief — Slice 1a: People & Team Per-Field Registers + `GraphSnapshot`
- **Base:** Slice `0b` | **Budget:** `<= 380` prod LOC.
- **Files:** `src/core/graph/{mod.rs,records.rs,snapshot.rs,tests.rs}`, `src/core/sync_state.rs`, `src/core/meetings.rs` (add `source_device_id`), `src/core/mod.rs`.
- **Requirements:**
  1. Register `people/graph.json` and `people/meeting-links.json` in `sync_state::supported()`.
  2. Implement per-field flat depth-1 registers (`person_core:*`, `person_org:*`, `person_side:*`, `person_alias:*`, `person_email:*`, `team:*`, `membership:*`, `mlink_part:*`, `mlink_team:*`, `mlink_org:*`) with `workspace_id` (`PERSONAL_WORKSPACE_ID`), `extra`, and per-field `{ cleared_manually, locked, authority, revision }`.
  3. Key `meeting-links.json` strictly by `UUIDv5(NS_MEETING, "hex/" + source_device_id + "/" + folder)`.
  4. Build immutable `Arc<GraphSnapshot>` off the UI thread (zero queries during UI render).
- **Verification:** Property tests proving concurrent offline alias edit never clobbers manual org-clear lock, canonical meeting UUID convergence across two devices, and unknown-field round-trips.

### Worker Brief — Slice 2a: Revision-Safe `person_id` in `speaker-labels.json`
- **Base:** Slice `1a` | **Budget:** `<= 260` prod LOC.
- **Files:** `src/core/speaker_labels.rs`, `src/core/speakers.rs`, `src/core/retranscribe.rs`, `src/core/retranscribe_tests.rs`.
- **Requirements:**
  1. Bump `Labels` to `schema: 2` (reading `schema: 1` losslessly) adding `person_id: Option<String>` beside display names and a `diarization_fingerprint` alongside PR `#1309`'s `Words` hash.
  2. Invalidate affected bindings when retranscription swaps diarization clusters even if words match; extend `without_lines()` to preserve whole-speaker `person_id` only when cluster IDs match; keep peer meetings read-only.
  3. Add exact-seconds + raw-speaker-ID line targeting so naming `s2` never renames `s3` (even when both render as `Them` AND even when `s2` and `s3` start in the **same second**).
- **Verification:** Retranscribe swap/restore tests, `s2` vs `s3` isolation test (including same-second overlap!), backward-compat `schema: 1` read test.

### Worker Brief — Slice 3.0: Single UI Routing Hub PR
- **Base:** Slices `1a`, `1c`, `1e` | **Budget:** `<= 320` prod LOC.
- **Files:** `src/ui/mod.rs`, `src/ui/nav.rs`, `src/ui/refresh.rs`, `src/ui/edit_worker.rs`, `tools/linux-boundary-inventory.json`.
- **Requirements:**
  1. Hydrate `Arc<GraphSnapshot>`, `Organizations`, and `ChatsIndex` on the background refresh worker **after first frame** (zero new synchronous work in `State::new`).
  2. Add `Page::{TeamDetail, Projects, ProjectDetail, Chats}` routing hooks and `edit_worker::Job` variants so Slices `3a`–`3c`, `4a`–`4c`, and `5c` own strictly disjoint `src/ui/` files and run fast `full_rust=false` CI shards in parallel!
- **Verification:** Startup constructor probe (zero new sync I/O), `style_guard.py`, `prove_linux_boundaries.py`.

### Worker Brief — Slice 5a: Scoped Ask Retrieval & Runner Isolation (Privacy Gate)
- **Base:** Slices `1a`, `1c`, `1e` | **Budget:** `<= 360` prod LOC.
- **Files:** `src/core/ask_scope.rs` (new), `src/core/ask_all.rs`, `src/core/ask_session.rs`, `src/core/ask.rs`.
- **Requirements:**
  1. Key `ask_session` warm actors by `(workspace_id, thread_id, scope_hash, runner_id, authorized_context_revision)`.
  2. Implement fail-closed `ScopedContextBuilder` (`AllMeetings | Meeting | Project | Team | Organization | Person`) injecting entity `instructions` + scoped Memory + authorized meeting summaries (`CONTEXT_CAP = 120_000`). Empty/deleted/unauthorized scope NEVER falls back to `AllMeetings`.
  3. Restrict non-`AllMeetings` runner access strictly to authorized meeting IDs (never raw `meetings_dir`); block silent local→cloud fallback.
- **Verification:** Automated canary privacy tests seeding unrelated scopes with unique tokens across sequential warm sessions, retries, and empty scopes.
