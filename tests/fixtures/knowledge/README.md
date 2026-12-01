# Synthetic knowledge-question corpus

This fixture tree is invented data only. Names, companies, addresses, events and identifiers are synthetic; email domains use `.invalid`. The fixed clock is `2026-02-07T09:00:00Z`; search cases use `k = 5` and at most five expected hits.

`questions.json` has 36 versioned single-operation cases and 3 batch cases. Batch cases are exactly one parallel call: either one `search` with a `queries` array (at most 8) or one `card` with an `entities` array (at most 8). Duplicate items across sub-queries are returned once with their matching sub-query indexes, under one shared output cap and one `cut` flag.

## Coverage matrix

| Category | Trap or behavior | Cases |
| --- | --- | --- |
| transcript | transcript_only_fact: a fact appears only in transcript text | q001-transcript-only-fact |
| alias | alias: Mira resolves to Meera Kulkarni | q002-alias-mira |
| alias | misspelling: Pria Nair is a dictation typo for Priya Nair | q003-misspelled-pria |
| ambiguity | ambiguous_attendee: two people share the first name Aarav and return suggestions | q004-ambiguous-aarav |
| lifecycle | forgotten_id: forgotten memory is not returned | q005-forgotten-memory |
| lifecycle | deleted_id: deleted meeting and chat ids are not returned | q006-deleted-meeting |
| lifecycle | unreviewed_proposal: pending memory is labelled unreviewed | q007-unreviewed-proposal |
| lifecycle | current decision beats generated and superseded distractors | q008-current-decision |
| lifecycle | superseded: Elasticsearch decision needs include_history and has an unknown confirmation baseline | q009-superseded-decision |
| lifecycle | retired: shared-index decision needs include_history and has an unknown confirmation baseline | q010-retired-decision |
| conflict | active_conflict_pair: February and March launch commitments conflict | q011-active-conflict, b003-launch-conflict-compare |
| freshness | source_changed: decisions.md changed after the memory baseline | q012-changed-source |
| freshness | source_unchanged: roster.md did not change | q013-unchanged-source |
| freshness | source_unknown_baseline: missing baseline is labelled baseline unknown, not stale | q014-unknown-baseline |
| freshness | cold_item: old unlinked chat is skipped by default and returned with include_cold | q002-alias-mira, q015-cold-item |
| freshness | missing_source_path: kb/missing.md is referenced but absent | q016-missing-source |
| isolation | confidential_project: Umbra is denied without a grant, absent from unnamed broad project search, and present when named | q017-confidential-denied, q018-confidential-granted, q033-broad-project-truncated |
| capture | duplicate_capture: two captures of one calendar event collapse to one answer | q019-duplicate-capture |
| multilingual | hindi_english_same_timestamp: Hindi and English views cite the same time | q020-hindi-view, q021-english-view |
| distractor | generated_text_distractors: generated chat text does not outrank memory | q022-generated-distractor |
| ranking | owner-confirmed memory ranks before inferred memory | q023-owner-confirmed-ranking |
| ranking | source-supported memory ranks before inferred memory | q024-source-supported-ranking |
| tasks | open tasks exclude confidential projects and fit within k=5 | q025-open-tasks |
| tasks | completed tasks are filtered separately | q026-completed-tasks |
| card | meeting, person and project cards resolve entity context | q027-meeting-card, q028-person-card, q029-project-card |
| provenance | answers expose origin, basis, status and citation context | q030-owner-confirmed-provenance, q031-source-supported-provenance, q036-chat-citation |
| truncation | broad queries cut at k=5 and report omissions | q032-broad-launch-truncated, q033-broad-project-truncated |
| isolation | personal_workspace and team_workspace stay isolated | q034-team-isolation, q035-personal-workspace |
| batch | open tasks for every attendee of a meeting use exactly one search call with two queries | b001-attendee-open-tasks |
| batch | decision evidence uses exactly one search call with three queries | b002-decision-evidence |
| batch | conflict comparison uses exactly one card call with two entities | b003-launch-conflict-compare |

## Flags and labels

Item labels describe why or how that item is returned. `mentioned` is reserved for hits present through derived links, such as an approved person alias; direct transcript, notes, memory, KB or chat content hits and explicit citations are not labelled `mentioned`. `baseline_unknown` means no confirmation baseline exists and is never a substitute for `stale`. Top-level `stale`, `conflict`, `unreviewed`, `suggested`, `mentioned` and `baseline_unknown` flags are true exactly when at least one expected item carries that label. Top-level `cut` mirrors the case's explicit truncation expectation. Answer `kind` is the source/item kind, while `origin` is the ADR provenance class: `record`, `generated` or `external`. Tasks and unaccepted proposals are generated in this fixture; user chat is a record, assistant chat is generated, and accepted external summaries are external.

## Layout

- `hex-input/`: 13 synthetic capture folders for 12 logical meetings. One calendar event has a duplicate capture. No audio files are present.
- `memory/records.json`: 20 records covering proposed/active/superseded/retired/forgotten status and owner-confirmed/source-supported/inferred/unknown bases, plus pending, accepted and rejected proposals.
- `kb/`: roster, decisions, glossary and a tiny valid docx ZIP with its expected extracted text.
- `chat/`: three C1 thread envelopes and twelve C1 message envelopes.
- `source-state.json` and `links.json`: sidecars for source freshness, grants, confirmed-content hashes, links and future fields that are not yet engine fields. Confirmed-content hashes are per memory record and cited source reference: meeting references hash normalized transcript text, timestamped meeting references hash the timestamped passage, and KB references hash the normalized KB revision text. The SQLite decision KB baseline is the pre-change reconstruction of `kb/decisions.md` before the final two decision lines were added. Meetings, memory records, proposals, projects and KB files have explicit workspace assignments in `item_workspaces`; tasks and notes inherit the workspace of their meeting, while chat envelopes carry their C1 workspace id directly. Aurora Launch is the personal workspace fixture project; Mercury Retrieval and Umbra Compliance are team workspace fixture projects.
- `schema/search.answer.schema.json` and `schema/card.answer.schema.json`: future answer envelopes. Items carry stable id, citeable path or meeting URI, passage/context, speaker/time where relevant, origin/basis/status and labels; answers carry `cut`, coverage and omissions.

The fixture byte budget is 2,000,000 bytes.
