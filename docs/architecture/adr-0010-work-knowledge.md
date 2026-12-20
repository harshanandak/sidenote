# ADR 0010: Work knowledge: sources, links, index and agent tools

Status: proposed, 2026-12-01. Builds on ADR 0001 (ids, entities, Store, proposals), ADR 0005 (one tool catalog), ADR 0007 (local FTS5 index, chat threads). Amends ADR 0007 in two places:
- the index file layout: one file per workspace instead of one `local/index.sqlite`;
- the index source: a personal-only `LegacySource` may feed the index before the Store exists, handing over to the Store one entity at a time (point 3).

Unblocks issue 171 (tags and backlinks).

## Context

Agents that help with work ask the same questions every day: who is this person, what did we decide, what is open, what was said. Today they answer by grepping folders or by paging meetings through `search_meetings` and `get_meeting`. Both are slow and both miss things:
- **Grepping is slow.** On the owner's laptop a plain search over the company folder took 92 s, because 94% of its 500,715 files were worktree and migration copies.
- **Transcripts get skipped.** Granola measured that 34% of agents never opened a transcript when the answer was only there. Two lines of tool instructions raised transcript use from 6% to 83%.
- **Quotes get invented.** Granola also found that up to 40% of answers held a quote the transcript did not support. "Paraphrase unless asked to quote" cut that to 6%. Source: https://www.granola.ai/blog/how-we-help-your-agent-find-what-its-looking-for

Much of what is needed already exists:
- `MemoryRecord` already carries sources, `first_seen`, `last_confirmed`, `basis`, `status` and `supersedes` (`src/core/memory.rs`).
- Agents write proposals only (ADR 0001 point 5).
- ADR 0007 decides a rebuildable, never-synced FTS5 index.
- `KnowledgeBase` in `config.json` points at one knowledge repo with `source_roots`, a people roster and a glossary.

What is missing:
- support for several independent repositories or plain folders (today's `source_roots` are folders inside one repository), and for several workspaces;
- links between items;
- one ranking rule set;
- agent tools that answer in one call with sources.

Evidence for this ADR: a Bun and SQLite FTS5 probe over the owner's real data. It indexed 970 files and 10.2 MB of text. Results:
- search: 7 ms median, 15 ms max;
- change check over all files by modification time: 25 ms;
- first build: 5.0 s;
- index file: 17 MB;
- FTS `optimize`: 689 ms;
- `VACUUM`: 847 ms;
- updating a third of rows: 1 ms.

These numbers show the approach is feasible. They are not Rust measurements: loading, parsing and query plans differ, so the index PR measures its own timings against the budgets in point 9. The probe's memory use (about 90 MB) was mostly the Bun runtime. Research notes: `team-knowledge-tools.md` in the owner's review folder, covering Granola, Glean, Dust, Notion, Fireflies, Otter, Read.ai, Fathom, tl;dv, Circleback, Slack AI, Microsoft 365 Copilot, ChatGPT, Linear, Claude Code, Zep, Letta and others.

## Decision

### 1. Knowledge sources belong to a workspace

- **New entity `KnowledgeSource`** in `meetings-domain`. Fields:
  - `id`: v5 from `workspace_id` plus the normalized git remote URL, or v7 for a plain folder. Normalizing means: drop credentials, write SSH forms as `https://host/path`, lowercase the host, and remove a trailing `.git` and `/`. That way the SSH and HTTPS addresses of one repository give one id;
  - `workspace_id`;
  - `name`;
  - `kind`: `git` or `folder`;
  - `remote_url`, git only;
  - `source_roots[]`;
  - `ignore[]`
  - optional `roster_path` and `glossary_path`, synced with the source so devices use the same roster and glossary.

  It is a record, so it syncs with its workspace, and on a team everyone sees the same sources.
- **Local paths are device-local.** `config.json` maps `source_id` to a local path. A source with no path on this device shows as "not on this laptop" in `status`. It never shows up as empty results.
- **Plain folders work too.** They are read as they are and labelled "not versioned". Sidenote writes nothing into a user's folder.
- **Default ignores:** `.worktrees`, `.git`, `node_modules`, `target`, backup and migration copies. A source's own `ignore[]` adds to these.
- **Migration:** today's `KnowledgeBase` becomes one `KnowledgeSource` in the personal workspace, keeping its roster and glossary settings.

### 2. One index per workspace, inside the app

- **Location:** `local/index/<workspace_id>.sqlite`, built with rusqlite and bundled FTS5. This amends ADR 0007's single `local/index.sqlite`.
- **Per workspace:** search never crosses a workspace unless the caller asks for it, and removing a workspace deletes one file. This matches ADR 0003: team content moves only by an explicit copy.
- **Rebuildable and never synced:** the schema version in the file triggers a rebuild, and deleting the file loses nothing.
- **Off the UI thread:** all index work runs on the background worker (issue 174).
- **What it covers:**
  - meetings, with transcripts as passages;
  - generated notes and user notes;
  - tasks;
  - memory records;
  - people and companies;
  - chat threads (ADR 0007);
  - knowledge source files: Markdown, text and JSON.

  Audio is never indexed. Forgotten memory records and forgotten source sets are never indexed.
- **Passages:** about 800 characters each, split at speaker turns. Each carries the item id, speaker, `at_ms` and the meeting's attendees, so a hit can point to the exact moment.
- **Origin per item:**
  - `record`: written or accepted by a person, or a source file;
  - `generated`: AI-written, such as summaries and Ask answers;
  - `external`: an accepted external summary, with its provenance.

  Generated text ranks below records and never counts as evidence for a fact.

### 3. The index reads through a seam

```rust
pub trait IndexSource: Send + Sync {
    fn changes(&self, workspace: WorkspaceId, since: &Cursor) -> Result<IndexChanges>;
}
```

- **`LegacySource` now, personal workspace only.** It reads through the existing loader functions, never raw store files, plus file modification times for knowledge sources and Hex folders. Today's loaders (for example `meetings::scan`) do not know about workspaces. So `LegacySource` returns an error for any workspace other than the personal one, and a team workspace gets no index until a workspace-aware source exists. This keeps ADR 0003's rule: personal content enters a team only by an explicit copy.
- **`StoreSource` later, one entity at a time.** It wraps `Store::changes(cursor)`. Each entity kind moves from `LegacySource` to `StoreSource` only when that kind lives on the Store (chat after F3, meetings after F4, tasks, memory and checks after F5). A parity test must also show that both sources return the same ids and content hashes for that kind. Until then, the legacy reader keeps serving it. Search and ranking do not change when a source switches.

### 4. Links: explicit links sync, derived links stay local

- **New entity `Link`.** Fields:
  - `id`, a UUID v5 derived from the workspace, relation kind and both typed endpoints
  - `workspace_id`;
  - `src` and `dst`, entity ids;
  - `kind`: `attended`, `owns`, `tagged`, `about_project`, `member_of`, `supersedes`, `references` or `decided_in`;
  - `created_by`;
  - `provenance`.

  Use `Id::from_key("<ws>/<kind>/<src kind>:<src id>/<dst kind>:<dst id>")` for the Link id. Two devices adding the same tag create one record. Removing and restoring the tag keeps that id.

  Endpoints must differ. Meetings use `meeting_id(device, folder)`. Derive UUID v5 references for memory records and manual tasks from their ids, projects from their catalog ids and people from their person-type memory record ids. AI tasks and annotations cannot be endpoints until they have stable ids.

  | Kind | Source | Destination |
  | --- | --- | --- |
  | `tagged` | meeting, annotation, task, memory record | person, project, task, meeting, annotation |
  | `about_project` | meeting, task, memory record, chat thread | project |
  | `attended` | person | meeting |
  | `owns` | person | task |
  | `member_of` | person | company, project |
  | `supersedes` | memory record | memory record |
  | `references` | any | any |
  | `decided_in` | memory record | meeting |

- **Before the Store migration**, only `tagged`, `references`, `decided_in` and `member_of` use Link records. Card reads attendance, ownership, project assignment and supersession from their existing stores. Each relation has one source of truth.
  - Use the logical sync stores `links.json` and `knowledge-sources.json` with one whole-record register per id. The F4 and F5 migrations each require a parity test.
  - Only tags a person types or accepts become explicit links (issue 171). Tags generated by a summary stay in the local index as "mentioned" and never sync.
- **Derived links** live only in the index:
  - exact matches of a person's approved alias or email;
  - `[[D-###]]` and similar references inside knowledge files.

  They are rebuilt with the index and never synced, so a wrong derived link stays on one device. They are shown as "mentioned", never as fact.
- **No AI extraction at index time.** A later, optional pass may propose links as `Proposal`s tied to exact passages. A person accepts each one, and only then does it become an explicit `Link`.
- **Links stay inside one workspace.** Applying a `Link` whose `src` and `dst` belong to different workspaces is rejected. Every traversal filters by the selected `workspace_id`.
- **Neighbours in plain SQL.** `card` and the link boost follow one hop. Two hops use a recursive query over the same table. No graph database.

### 5. Names resolve without guessing

- **Order of matching:** exact email, then an approved alias on a `Person`, then an exact name.
- **More than one match:** return the candidates with their evidence. Never pick one.
- **AttendeeSuggestion stays a suggestion.** Two people are never merged on name alone.
- **Speaker corrections** are stored beside the transcript and never rewrite it.

### 6. Ranking

The ranking starts from BM25 with column weights: title 3, passage 1, speaker and attendees 2. It then multiplies by bounded factors. The values below are starting points. They change only on question-set results (point 10).

| Factor | Start value |
|---|---|
| Basis or origin | OwnerConfirmed 1.0, SourceSupported 0.85, Unknown 0.7 (the default for migrated records), Inferred 0.6, generated 0.5, Proposed records 0.5 and labelled "unreviewed" |
| One-hop link to a person, project or company named in the query | up to 1.2 |
| Pinned by a person | 1.25 |
| Use in the last 30 days | up to 1.1, from the usage record below. Agent citations never count as confirmation. |
| Fading | half-life of 90 days for meetings, notes and chat. None for decisions and OwnerConfirmed records. |

- **Usage record, outside the index.** Each workspace has a device-local `local/usage/<workspace_id>.sqlite`, never synced, kept outside the index so a rebuild doesn't lose it.
  - Each row: item id, day, and a count of each event.
  - Events: `opened` (an item or passage fetched after a search, or expanded in `card`) and `cited` (an item named in an answer's `citations`, per ADR 0007).
  - Being merely returned in results does not count. Otherwise top results would boost themselves.
  - Rows older than 90 days are dropped.
  - It stores no query text. Deleting it only resets usage boosts and the cold-tier "used" test.
- **Proposed records:** pending proposals are indexed, labelled "unreviewed", and never shown as facts in `card`.
- **Excluded by default:** Superseded and Retired records, which history views and `include_history` still show.
- **Conflicts are shown, not settled.** Two Active records of the same type about the same person or project, with no `supersedes` between them, come back together marked `conflict`. Newest does not win.
- **Stale marking, from a baseline that survives a rebuild.**
  - `MemoryRecord` gets an additive field, `confirmed_content: { source_ref: content_hash }`. It is written when a person accepts or confirms the record, and it syncs with the record (ADR 0001 point 7: additive, with an upgrade function).
  - For `meeting:<key>[@HH:MM:SS]`, read the `text` values from Hex's `transcript.ndjson` in file order and join them with LF. With a time anchor, use only the row where `start_ms <= t < end_ms`. Re-running Sidenote speech recognition alone leaves the baseline unchanged.
  - For `kb:<path>[@<revision>]`, read the file at the cited revision. If omitted, use the configured knowledge base revision.
  - For notes, use only the cited text. For each cited part, convert CRLF and lone CR to LF, trim trailing whitespace from each line, then drop trailing LFs. Hash the normalized UTF-8 bytes with SHA-256 and store the digest as 64 lowercase hexadecimal characters.
  - `LegacySource` and the Store use this same rule. A Store blob id covers the whole blob, including provenance and other language views (ADRs 0003 and 0009). Changing the content hash scheme requires a version tag in `confirmed_content` and a migration rule.
  - The index compares the current hash of each cited source with the stored one. If any differs, the record is shown `stale` until a person reviews it. Because the baseline lives in the record, every device and every rebuild reaches the same answer.
  - Records with no baseline (all records created before this field) show "baseline unknown", not `stale`.
  - The existing `source_fingerprint` covers which sources are cited, not their content.

### 7. Tiering and maintenance

The roadmap uses "compaction" for sync journals (S4), so this is called tiering. Nothing is ever deleted.
- **Cold tier.** An item goes cold when all of these hold:
  - it is older than 180 days;
  - nothing links to it;
  - it is not pinned;
  - it is meeting talk, notes or chat;
  - it has no `opened` or `cited` event in the usage record for 90 days.

  Default search skips cold items, and `include_cold` reaches them.
- **Daily light pass** on the first index run after 24 hours: re-tier, refresh stale marks, refresh scores. This took 1 ms in the probe.
- **Weekly heavy pass** inside the daily check: FTS `optimize` and `VACUUM`, about 1.5 s in the probe. It also builds a review list of conflicts, stale records and ambiguous names, which the daily check shows to a person.
- **Optional monthly rollup per project.** It picks the top existing lines with links back to each one and writes no new text. It is rebuilt each time, never edited.

### 8. Agent tools: one contract

The tools ship on the local MCP server first. The CLI follows as `sidenote.exe search|card --json` on the same core API, then the remote MCP through `meetings-tools` (roadmap T1, V9). The CI scorer calls the core functions directly.

- **`search`**
  - Inputs: `queries[]`, at most 8, with `query`, `workspace?`, `source?`, `project?`, `person?`, `kinds?`, `from?`, `to?`, `include_cold?`, `include_history?`, `limit` for each query, and one `cursor` for the batch.
  - Each hit returns: item ref, kind, origin, title, snippet, speaker, `at`, source path or `meeting://` URI, basis, status and flags (`conflict`, `stale`).
  - The result also returns `truncated` and `coverage`: sources searched, sources missing on this laptop, and peers present.
- **`card`**
  - The first release exposes `card` only on local MCP. Issue 719 covers the CLI.
  - Each call takes 1 to 8 entries in `entities[]`. Supply `name` or `id` and an optional `workspace` for each entry.
  - For an ambiguous name, return each candidate's person record as an item labelled `suggested`. Add the omission "ambiguous attendee needs user selection" (fixture `q004-ambiguous-aarav`). Leave the choice to the user.
  - For a single match, include the following details.
    - role and team, aliases;
    - the 5 most recent meetings;
    - open tasks;
    - Active records with basis and sources;
    - conflicts;
    - related chat threads;
    - "mentioned" derived links, labelled as such.
- **Batch reads:** Rust runs the queries or entity lookups in parallel on WAL read-only connections. An item matching several entries is returned once, with the indexes of the entries it matched.
- **Size:** one shared cap of about 4,800 characters (about 1,200 tokens) covers the whole batch answer. Both tools say when they cut.
- **Typed answers:** both publish `outputSchema` and return `structuredContent`. Code-mode clients can script calls and keep intermediate results out of the model's context. Sidenote embeds no Psychoscript or other script runtime. Revisit if agents need multi-step logic that batches cannot express.
- **Agent rules** ship in three places, so every user's agents get them:
  - the MCP server instructions;
  - the tool descriptions;
  - Ask's base instructions (`ask_base.txt`, `ask_all_base.txt`).

  The rules:
  - "The summary is an index; the transcript is the record."
  - "Paraphrase unless asked to quote; quote only text returned in a passage."
  - "No result means no record, not that it did not happen."
  - "Use `card` for a person or project before searching files."

### 9. Speed and size budgets

- **Search:** p95 of 50 ms or less per query on the 2,000-meeting synthetic scene. This matches issue 174. Issue 174's own release check (per keystroke, on the reference laptop, with no visible lag) still applies; the CI scorer does not replace it.
- **First build:** 10 s or less for 10 MB of text. The build goes newest first and saves checkpoints, so search works within seconds and an interrupted build resumes.
- **Size:** at most 200 MB per workspace index. Past that, `status` warns and point "Revisit if" applies.
- **Hard caps everywhere:** every query and page has a cap on candidates and bytes for each kind of item, including chat and tool output. T3 Code's reports of 100 MB snapshots and out-of-memory crashes came from one kind that had no bound.
- **Memory:** measured in the index PR, with SQLite `cache_size` set explicitly.

### 10. Question set

- **CI.** A synthetic corpus under `tests/fixtures/knowledge/` contains:
  - facts that appear only in a transcript;
  - aliases and dictation misspellings;
  - two people sharing a first name;
  - conflicting and superseded records;
  - a missing meeting;
  - a cold item;
  - a team and a personal workspace, to check nothing leaks between them.

  A scorer in CI reports recall@5 and checks conflict and stale flags, workspace isolation and the size cap. It runs on GitHub runners, like every other test.
- **Real data.** A local set of 30 owner questions is run weekly from the call log. It scores retrieval, answer accuracy and invented quotes separately, and is never committed.
- **Call log.** A device-local log records tool, milliseconds, hit count and whether the answer was cut. It holds no query text unless the user turns that on. Per-item use is in the usage record (point 6), not here.

### 11. Behaviour in real setups

These rules make the design work for users other than the first one. The scenarios behind them: a solo consultant, clients under NDA, a team recording the same meeting, documents in synced cloud folders, Hindi-English meetings, years of data, agents running with the app closed, deletes, and long chat threads.

- **Cold start.** With no roster, people come from meeting attendees and calendar names as `AttendeeSuggestion`s. `card` shows them as "suggested" until a person confirms them.
- **Scope comes from the MCP grant.** A connection is granted one workspace, or a list of projects in it. `search` and `card` never go past the grant. A project marked confidential is left out of searches that don't name it.
- **One meeting, several recordings.** Captures of the same calendar event (same event id, or the same start time and attendees) are grouped. One is the main item; the others are listed under "also recorded by" and searched as one.
- **Documents.**
  - Text is extracted from `.docx`, `.pptx` and `.xlsx` (zip plus XML, no extra runtime), with PDF text in a later step.
  - Files over 20 MB and binaries are skipped.
  - Cloud-only placeholders (Windows recall-on-access, macOS dataless files) are never opened, because opening one starts a download. They are counted in `coverage`.
- **Languages.** Where a transcript has an original-language text and an English translation (ADR 0009), both are indexed as two views of the same timestamped passage.
- **Misspelled names.** A second FTS5 table uses the trigram tokenizer over names, titles and short text, folding case and accents. It runs only when the main search returns few hits. It returns "did you mean" candidates and never merges people. The KB glossary expands queries with approved terms only.
- **One writer.** The app writes the index while it runs. With the app closed, the `sidenote.exe --mcp` stdio process takes the index lock, catches up changed files for at most 2 s, then answers and reports the index age. Otherwise it opens read-only. MCP reads, and later CLI reads, use separate read-only connections in WAL mode, so they never block the writer.
- **Deletes are prompt.** A delete or forget is applied on the change pass that follows it. Until then, both `search` and `card` check every item they return (hits, card candidates, linked records and expanded content) against the deleted and forgotten ids read from the source of record at query time, and drop the matches, even when the index has not caught up. Revoking or leaving a workspace deletes its index file and usage record.
- **FTS row ids.** FTS rows key on the items table's `INTEGER PRIMARY KEY`, and the weekly pass runs an FTS `rebuild` after `VACUUM`. T3 Code documents that `VACUUM` can change row ids under FTS.
- **Chat threads (with roadmap C1).**
  - A compact thread list (title, latest activity, status) is kept apart from message bodies.
  - Messages load newest first, a page at a time with a cursor, within byte and row caps.
  - A search hit names the message and opens the thread at that point.
  - "Continue in another agent" picks the original request and recent exchanges within a token budget, and lists what it left out, without an AI-written summary.

  These follow T3 Code's thread paging, thread schema, ThreadSearch and portable handoffs.
- **Out of scope:**
  - cloud-only sources (Notion, Google Docs, SharePoint not synced to disk), for which agents use those services' own tools;
  - images, audio and video as content.

## Options rejected

- **A separate Bun engine** with its own index: it skips the Store seam, duplicates people and facts logic, cannot serve the remote MCP, and needs a runtime download.
- **One index file for all workspaces:** one missing filter would leak team content, and removing a workspace would mean deleting rows instead of a file.
- **A graph database, or links extracted by AI at index time:** an AI call per note plus a second database. Wrong edges would spread silently. Graphiti itself uses graph distance only as an optional re-ranking step after search.
- **Vectors and embeddings:** an added model and index with no measured need. Revisit if the question set shows misses that only differ in wording.
- **Syncing the index or derived links:** both are rebuildable, and syncing them would spread one device's mistakes.
- **AI-written rolling summaries as the record:** they keep stale facts with nothing marking them as replaced.

## Consequences

- Agents answer "who, what was decided, what is open, what was said" in one call, with sources, inside one workspace.
- Tags and backlinks (issue 171) and `card` read one links table.
- Two new synced entities (`KnowledgeSource`, `Link`) and one additive `MemoryRecord` field (`confirmed_content`), each with an upgrade function and test (ADR 0001 point 7).
- Until each entity kind moves onto the Store, `LegacySource` has to follow changes to its JSON store loader, and team workspaces have no index.

## Revisit if

- The question set misses more than 20% of multi-hop questions with one-hop links. Then consider deeper link queries or reviewed AI-proposed links.
- Search p95 goes above 50 ms, or one workspace's index grows past 200 MB. Then tune FTS5, or consider Tantivy as ADR 0007 notes.
- Agents keep citing generated text as fact despite its origin label.

## First step

Roadmap lane C4, widened. These two can run in parallel:
- the question-set corpus and CI scorer;
- `IndexSource` with `LegacySource`, the per-workspace index file, and transcript passages.

Then `search` on MCP, then `Link` and `card` together with issue 171. The CLI follows on the same core API.
