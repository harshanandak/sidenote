# ADR 0010: Work knowledge: sources, links, index and agent tools

Status: proposed, 2026-12-01. Builds on ADR 0001 (ids, entities, Store, proposals), ADR 0005 (one tool catalog), ADR 0007 (local FTS5 index, chat threads). Amends ADR 0007 on the index file layout. Unblocks issue 171 (tags and backlinks).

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
- support for several folders and several workspaces;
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

SQLite is the same engine under rusqlite, so these timings carry over. The probe's memory use (about 90 MB) was mostly the Bun runtime and does not carry over. Research notes: `team-knowledge-tools.md` in the owner's review folder, covering Granola, Glean, Dust, Notion, Fireflies, Otter, Read.ai, Fathom, tl;dv, Circleback, Slack AI, Microsoft 365 Copilot, ChatGPT, Linear, Claude Code, Zep, Letta and others.

## Decision

### 1. Knowledge sources belong to a workspace

- **New entity `KnowledgeSource`** in `meetings-domain`. Fields:
  - `id`: v5 from `workspace_id` plus the git remote URL, or v7 for a plain folder;
  - `workspace_id`;
  - `name`;
  - `kind`: `git` or `folder`;
  - `remote_url`, git only;
  - `source_roots[]`;
  - `ignore[]`.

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

- **`LegacySource` now.** It reads through the existing loader functions, never raw store files, plus file modification times for knowledge sources and Hex folders.
- **`StoreSource` later.** It wraps `Store::changes(cursor)` once roadmap F2 lands. Search and ranking do not change when the source switches.

### 4. Links: explicit links sync, derived links stay local

- **New entity `Link`.** Fields:
  - `id` (v7);
  - `workspace_id`;
  - `src` and `dst`, entity ids;
  - `kind`: `attended`, `owns`, `tagged`, `about_project`, `member_of`, `supersedes`, `references` or `decided_in`;
  - `created_by`;
  - `provenance`.

  Explicit links are user content: tags (issue 171), accepted attendees, task owners and `supersedes`. They go through the Store and sync like any record.
- **Derived links** live only in the index:
  - exact matches of a person's approved alias or email;
  - `[[D-###]]` and similar references inside knowledge files.

  They are rebuilt with the index and never synced, so a wrong derived link stays on one device. They are shown as "mentioned", never as fact.
- **No AI extraction at index time.** A later, optional pass may propose links as `Proposal`s tied to exact passages. A person accepts each one, and only then does it become an explicit `Link`.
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
| Basis or origin | OwnerConfirmed 1.0, SourceSupported 0.85, Inferred 0.6, generated 0.5 |
| One-hop link to a person, project or company named in the query | up to 1.2 |
| Pinned by a person | 1.25 |
| Agent use in the last 30 days | up to 1.1. Agent citations never count as confirmation. |
| Fading | half-life of 90 days for meetings, notes and chat. None for decisions and OwnerConfirmed records. |

- **Excluded by default:** Superseded and Retired records, which history views and `include_history` still show.
- **Conflicts are shown, not settled.** Two Active records of the same type about the same person or project, with no `supersedes` between them, come back together marked `conflict`. Newest does not win.
- **Stale marking.** The index stores a content hash per source item. When a meeting's transcript or notes change after a record's `last_confirmed`, every record that cites that meeting is marked `stale` until a person reviews it. The existing `source_fingerprint` covers the set of sources, not their content, so this hash is new.

### 7. Tiering and maintenance

The roadmap uses "compaction" for sync journals (S4), so this is called tiering. Nothing is ever deleted.
- **Cold tier.** An item goes cold when all of these hold:
  - it is older than 180 days;
  - nothing links to it;
  - it is not pinned;
  - it is meeting talk, notes or chat;
  - it has not been used in 90 days.

  Default search skips cold items, and `include_cold` reaches them.
- **Daily light pass** on the first index run after 24 hours: re-tier, refresh stale marks, refresh scores. This took 1 ms in the probe.
- **Weekly heavy pass** inside the daily check: FTS `optimize` and `VACUUM`, about 1.5 s in the probe. It also builds a review list of conflicts, stale records and ambiguous names, which the daily check shows to a person.
- **Optional monthly rollup per project.** It picks the top existing lines with links back to each one and writes no new text. It is rebuilt each time, never edited.

### 8. Agent tools: one contract

Each tool is exposed in three places: on the local MCP server, as `sidenote.exe search|card --json`, and later on the remote MCP through `meetings-tools` (roadmap T1, V9).

- **`search`**
  - Inputs: `query`, `workspace?`, `source?`, `project?`, `person?`, `kinds?`, `from?`, `to?`, `include_cold?`, `include_history?`, `limit`, `cursor`.
  - Each hit returns: item ref, kind, origin, title, snippet, speaker, `at`, source path or `meeting://` URI, basis, status and flags (`conflict`, `stale`).
  - The result also returns `truncated` and `coverage`: sources searched, sources missing on this laptop, and peers present.
- **`card`**
  - Inputs: `name` or `id`, and `workspace?`.
  - Returns either `candidates` when a name is ambiguous, or one entity with:
    - role and team, aliases;
    - the 5 most recent meetings;
    - open tasks;
    - Active records with basis and sources;
    - conflicts;
    - related chat threads;
    - "mentioned" derived links, labelled as such.
- **Size:** both cap their answer at about 4,800 characters (about 1,200 tokens) and say when they cut.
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

- **Search:** p95 of 50 ms or less per query on the 2,000-meeting synthetic scene (issue 174).
- **First build:** 10 s or less for 10 MB of text.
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
- **Call log.** A device-local log records tool, milliseconds, hit count and whether the answer was cut. It holds no query text unless the user turns that on.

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
- Two new synced entities (`KnowledgeSource`, `Link`), each with an upgrade function and test (ADR 0001 point 7).
- Until roadmap F2 lands, `LegacySource` has to follow changes to the JSON store loaders.

## Revisit if

- The question set misses more than 20% of multi-hop questions with one-hop links. Then consider deeper link queries or reviewed AI-proposed links.
- Search p95 goes above 50 ms, or one workspace's index grows past 200 MB. Then tune FTS5, or consider Tantivy as ADR 0007 notes.
- Agents keep citing generated text as fact despite its origin label.

## First step

Roadmap lane C4, widened. These two can run in parallel:
- the question-set corpus and CI scorer;
- `IndexSource` with `LegacySource`, the per-workspace index file, and transcript passages.

Then `search` on MCP and the CLI, then `Link` and `card` together with issue 171.
