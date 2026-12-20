# Roadmap: build order

> **Status reconciliation (2026-12-20, against `origin/main`):** Phases 0–3 below include short
> status notes reflecting what has landed on `main` (notably Chats `#1440`, split Projects metadata,
> disposable SQLite WAL+FTS5 knowledge index `#1418`, and local-only People/Teams graph `#1357`).
> Phase 4 replaces the retired Worker V3 relay plan and paid launch gate with the locked
> **tunnel-first `sidenote serve` / hub** direction using **Tailscale**, **Cloudflare Tunnel
> (`cloudflared`)**, or **OpenCode Open Tunnel (OpenTunnel,
> https://github.com/anomalyco/opentunnel)** directly to the hub. Today `main` ships
> `--server --device-role server|hub` and a Linux loopback-only MCP endpoint (`127.0.0.1:6791/mcp`,
> gated to non-Stable, non-Full roles per `src/sync_owner.rs:165` and `src/mcp/network.rs:129`;
> see [linux-server.md](../linux-server.md) and [linux-operations.md](../linux-operations.md));
> the unified `sidenote serve` CLI and broader hub capabilities remain planned. The existing
> Cloudflare Worker relay remains an opt-in Labs preview documented in
> [self-host-relay.md](../self-host-relay.md).

Each lane is 1 to 3 days, runs in its own worktree, and is tested only in hosted CI. Foundation
lanes come first. Lanes with the same dependencies can run in parallel; keep 2 to 3 running at
once. The safety work in Wave 1 of `PLAN.md` (S03, S08, S09, S13, S04) runs alongside and is not
repeated here. UI lanes that show this work (Background tab, thread list, pairing screens) are
planned separately and start once their core lane lands.

Notation: **Deps** = lanes that must merge first. **Files** = the main files touched.
**Accept** = what CI or the reviewer must see before merge.

## Phase 0: foundation

> **Status on `origin/main`:** Hosted CI (F0, `.github/workflows/ci.yml`), `crates/meetings-domain/`
> (F1, including `ids.rs`, `entity.rs`, `provenance.rs`, `proposal.rs`, and `chat.rs`), and
> `src/core/store_io.rs` + `src/core/sync_state.rs` (v2 immutable JSON journals) are present.
> The originally proposed `src/core/store/` trait/adapter split (F2, F4, F5) and
> `src/core/status.rs` (F6) were not implemented under those paths; current persistence uses
> `src/core/sync_state.rs` with domain modules (`chat_store.rs`, `project_meta.rs`,
> `project_merge.rs`, `graph/`).

**F0. Hosted CI** (1 day)
- **Deps:** the owner's remote choice (see the summary). **Files:** `.github/workflows/ci.yml`, `build.ps1` (find the GNU toolchain without a fixed path).
- **Accept:** each push runs `cargo fmt --check`, `clippy -D warnings`, `build --locked` and `cargo test` on `windows-latest`. The check is green on main and required for merges.

**F1. Domain crate** (2 days)
- **Deps:** none. **Files:** root `Cargo.toml` (workspace), `crates/meetings-domain/` (`ids.rs`, `entity.rs`, `provenance.rs`, `proposal.rs`, licence files).
- **Accept:**
  - `Id<T>` with v7 and v5 constructors.
  - The meeting id function matches golden vectors.
  - Every entity round-trips through serde.
  - No IO dependencies.

**F2. Store API v1 and JournalEngine** (3 days)
- **Deps:** F1. **Files:** `src/core/store/{mod,api,journal}.rs`, `sync_state.rs` moved under `store/`, `src/core/mod.rs`.
- **Accept:**
  - The `Store` trait and its adapter tests exist.
  - The journal format is unchanged (a golden file test).
  - Existing tests pass.

**F3. Ticks and chat messages on Store** (1 day)
- **Deps:** F2. **Files:** `src/core/persistence.rs`.
- **Accept:** it writes the same journal keys as before (golden test), and the UI is unchanged.

**F4. MeetingSource seam** (2 days)
- **Deps:** F1, F2. **Files:** `src/core/meetings.rs`, `src/core/agent_tools.rs`, `src/core/store/meetings.rs`.
- **Accept:**
  - The UI list and MCP use one catalog.
  - Each meeting has a UUID and its legacy id, and MCP accepts both.
  - The MCP output snapshot is unchanged apart from the new `uuid` field.

**F5. Tasks, memory and checks on Store** (3 days)
- **Deps:** F2. **Files:** `src/core/{tasks,memory,check_state,daily_check,config}.rs`.
- **Accept:** no file outside `src/core/store/` names `sync_state`, and a CI grep check enforces it.

**F6. Status files v1** (1 day)
- **Deps:** none. **Files:** `src/core/status.rs`, `src/listener.rs`.
- **Accept:**
  - The listener writes `local/status/listener.json` with a heartbeat.
  - Unit tests cover atomic writes and the 60-second stale rule.
  - This unblocks the Background UI lane.

## Phase 1: sync engine (ADR 0002, 0003)

> **Status on `origin/main`:**
> - **Identity and keys (S5):** Device identity and Ed25519 signing keys exist in
>   `crates/sidenote-sync/src/identity.rs`, backed by OS-protected storage (DPAPI on Windows;
>   `CREDENTIALS_DIRECTORY/sidenote-key` or Secret Service on Linux) for the encrypted relay
>   replica (`local/relay/replica.sqlite`).
> - **Compaction (S4) and signed roster:** Own-journal compaction is implemented inside
>   `src/core/sync_state.rs` (landed with `#1357`). Signed roster/group state exists inside the
>   `sidenote-sync` replica used by the Labs relay preview.
> - **Still missing:** Signed v3 folder journals (S6) are **not** implemented for
>   `src/core/sync_state.rs`; folder journals remain v2 JSON with checksum verification rather
>   than Ed25519 signatures. `tests/sync_conformance.rs` and `automerge-pilot-results.md` are not
>   on `origin/main`.

**S1. Conformance suite and synthetic corpus** (3 days)
- **Deps:** F2. **Files:** `tests/sync_conformance.rs`, `tests/support/corpus.rs`, `docs/architecture/spikes/pilot-thresholds.json`.
- **Accept:**
  - Scenarios 1 to 12 and the property test run against `JournalEngine`.
  - The metrics JSON is uploaded as an artifact.
  - Scenarios 9 and 10 may be marked expected-fail until S2 lands.

**S2. Journal v3, part 1** (2 days)
- **Deps:** S1. **Files:** `src/core/store/journal.rs`.
- **Accept:**
  - Clock bound, change and size caps, and field-level keys for new kinds.
  - Scenarios 9 and 10 pass, and v2 is still read.

**S3. Automerge pilot** (3 days)
- **Deps:** S1. **Spec:** [spikes/automerge-pilot-spec.md](spikes/automerge-pilot-spec.md).
- **Accept:** `automerge-pilot-results.md` has M1 to M7 for both engines and a verdict, and ADR 0002's status is updated.

**S4. Own-journal compaction** (2 days)
- **Deps:** S2, and the S3 verdict keeping journals. **Files:** `src/core/store/journal.rs`.
- **Accept:** scenario 7 passes; compaction runs under the writer lock and writes backups first.

**S5. Keystore and device keys** (2 days)
- **Deps:** F1. **Files:** `crates/meetings-sync/src/keys.rs`, `src/core/keystore.rs`, `Cargo.toml` (`keyring`, `age`, `ed25519-dalek`).
- **Accept:**
  - Device keys are created and loaded from Windows Credential Manager.
  - CI uses the in-memory store.
  - A test finds no key material in the data folder.

**S6. Signed journals v3 and device roster** (3 days)
- **Deps:** S2, S5. **Files:** `src/core/store/journal.rs`, `crates/meetings-sync/src/roster.rs`.
- **Accept:**
  - Unsigned or forged journals after enrollment are rejected.
  - Roster add and revoke are verified.
  - The v2 acceptance rule from ADR 0002 holds.

## Phase 2: agents and pipeline (ADR 0006)

> **Status on `origin/main`:** The originally proposed `src/core/harness/` and `src/core/jobs/`
> module layouts were not implemented under those paths. Current code ships standalone Anuvani
> language detection (`src/core/lid/`, behind a Labs switch; see M5), `src/core/speech_jobs.rs`,
> legacy PowerShell pipeline scripts (`src/pipeline_*.ps1`), and the bounded Linux speech worker
> documented in [linux-server.md](../linux-server.md).

**H1. Harness trait and CliHarness** (3 days)
- **Deps:** none. **Files:** `src/core/harness/{mod,cli}.rs`, `src/core/{ask,ask_all,runner_process,runners}.rs`, `src/platform.rs`.
- **Accept:**
  - Ask and Ask All run through the trait.
  - Children start suspended and are attached to the job before resume (S11).
  - The child environment is cleaned (S05).
  - Provenance is returned.
  - The current policy is unchanged: OpenCode is still refused for Ask.

**H2. AcpHarness** (3 days)
- **Deps:** H1. **Files:** `src/core/harness/acp.rs`, `examples/fake_acp_agent.rs`, `Cargo.toml` (`agent-client-protocol`).
- **Accept:** CI tests against the fake agent cover:
  - session start and streaming;
  - a denied write permission;
  - a refused read outside the grant;
  - cancel and timeout.

**H3. Rust job runner with script stages** (3 days)
- **Deps:** F6. **Files:** `src/core/jobs/{mod,runner,stages}.rs`, `src/listener.rs`.
- **Accept:**
  - With `pipeline: "rust"` in config, the listener runs jobs in Rust in place of `hex-meeting-watch.ps1`.
  - Status is written per stage.
  - A job killed mid-stage resumes at that stage.
  - The 3-attempt retry rule holds.
  - CI uses fake scripts.

**H4. Quick title, notes and task classification on Harness** (3 days)
- **Deps:** H1, H3. **Files:** `src/core/jobs/stages/{quick_title,notes,tasks}.rs`, `assets/prompts/*.md.j2`.
- **Accept:**
  - A fake harness produces the expected files.
  - JSON outputs validate against schemas.
  - A CI grep finds no owner or company names in prompts.

**H5. Tool-free translation** (2 days)
- **Deps:** H4. **Files:** `src/core/jobs/stages/translate.rs`.
- **Accept:** `ToolPolicy::None` is enforced, a harness that cannot enforce it is refused, and S01 is closed.

**H6. Render and publish in Rust** (3 days)
- **Deps:** H3. **Files:** `src/core/jobs/stages/{render,publish}.rs`, `assets/templates/*.j2`.
- **Accept:**
  - Output matches the Python renderer on a synthetic meeting.
  - Publish is opt-in and backs up Hex originals.
  - Export paths stay inside configured roots (S10).

**H7. Audio preparation decision** (2 days, spike)
- **Deps:** H3. **Files:** `docs/architecture/spikes/audio-prep.md`.
- **Accept:** sherpa-onnx Rust bindings are compared with the uv Python path on synthetic audio in CI (time, memory, packaging size), and a recommendation is written.

**H8. Config v2: agents section** (2 days)
- **Deps:** H1. **Files:** `src/core/{config,runners}.rs`.
- **Accept:**
  - `runners.json` migrates with a backup first.
  - Migration is idempotent.
  - Uninstalled agents are marked "Not installed".

## Phase 2b: models and languages (ADR 0009)

Lanes marked **Owner audio** need the owner's real meetings to judge quality. Each of them runs once on the
owner's machine; the results file holds only numbers and labels, never transcript text. Every other lane is
judged in CI on synthetic or openly licensed clips.

Owner decisions of 2026-11-08 (see ADR 0009): everything builds on Hex; each language default is small
(ideally 100 to 300 MB) and fast on CPU, with bigger models opt-in; Sidenote uses a meeting model separate from
Hex's dictation model; small non-English models that Hex cannot load run through a provisional sherpa-onnx
runtime; users can declare their meeting languages and force a route; users may connect any OpenAI-compatible
endpoint, local or remote, with their own key. Every model size and quality figure stays unverified until M0
reports.

**M0. Real-meeting evaluation** (3 days; **public-clip results done 2026-11-09**, see ADR 0009 (b); real Hindi meeting audio still needed, first lane of Phase 2b)
- **Owner audio:** timings and error rates only.
- **Deps:** none. **Files:** `docs/architecture/spikes/pipeline-baseline.md`, `tools/pipeline_timings.ps1`. It also fills the `cpu_rtf`, `wer_hi_en` and `measured_on` fields for each tested model in the catalog.
- **Accept:**
  - Baseline: seconds per audio hour for prepare, each recognition pass, translation and notes, from the `audio-evidence.json` timing fields on at least 5 real meetings. Recognition calls per chunk are recorded.
  - Hex check: whether the local transcription service works on the owner's Windows build, and that `hex model transcribe --model <id>` leaves `transcription.model` unchanged.
  - Model comparison on consented real or mixed Hindi and English samples: Hex's installed Nemotron first, then the 150 MB Hinglish Whisper ONNX and a 190 MB IndicConformer pack through sherpa-onnx only if Nemotron fails on CPU speed or Hinglish quality. Each reports download size, CPU real-time factor and mixed-script WER (one normalization rule, written down).
  - Language ID is benchmarked separately from recognition, on mixed chunks.
  - The results file picks one default per language, or says none qualifies.
  - No transcript text leaves the machine, and no model is installed through `hex model install`.

**M1. Pipeline config v1** (2 days)
- **Deps:** H8. **Files:** `src/core/pipeline/{mod,config,provider}.rs`, `src/core/config.rs`.
- **Accept:**
  - The `pipeline` section, including `language_mode` (`auto`, `off` or `forced:<route>`) and the `endpoints` list (base URL and keystore key name, never the key), round-trips through serde (golden JSON).
  - Provider refs parse (`hex:`, `runtime:`, `endpoint:`, `acp:`, `cli:`, `off`).
  - A provider kind that a step does not allow is rejected with a plain message.
  - A config with no section loads as the `compat` profile, and migration is idempotent.

**M2. Model catalog file and search** (2 days)
- **Deps:** none. **Files:** `assets/catalog/models.toml`, `src/core/catalog.rs`, `docs/models/adding-a-model.md`, `.github/workflows/ci.yml` (catalog lint).
- **Accept:**
  - The CI lint checks the schema, SPDX ids, a `sha256` for each download URL and unique ids.
  - At least 15 seed entries, each with `source_url` and `verified_on`; size and quality fields read "unverified" until M0 measures them.
  - Unit tests cover search and the filters for task, language, size, licence and fit.

**M3. Hex model bridge** (2 days)
- **Deps:** M2. **Files:** `src/core/hex_models.rs`, `tests/support/fake_hex.rs`.
- **Accept:** against a fake `hex` in CI:
  - It parses `model list --json` v4 and `model devices`.
  - It never calls `hex model install`. A fake that records every call shows none, and `transcription.model` is unchanged after every operation.
  - GGUF import returns the new id.
  - One chunk is transcribed with `hex model transcribe --model <id> --language <code>` (or the local API with an explicit model), and the token never appears in logs.
  - A model that is not installed produces an "Install it in Hex" message, not an install.

**M4. Hardware tiers and fit badges** (1 day)
- **Deps:** M3. **Files:** `src/core/hardware.rs`.
- **Accept:** table tests map device lists to Light, Standard and GPU, and map catalog entries to "Fits GPU", "Runs on CPU, slower" or "Too large".

**M5. Language detection stage** (3 days)

Standalone code is available behind a default-off experimental Labs switch; see the
[prepared-audio sidecar stage](spikes/language-detect-stage.md). It does not route
transcription. H3/H7 integration and runtime accuracy, cost and memory qualification remain pending.

- **Owner audio:** for the mixed-language accuracy check.
- **Deps:** H3, H7. **Files:** `src/core/jobs/stages/language_detect.rs`, `src/core/lid/{mod,anuvani}.rs`.
- **Accept:**
  - Each chunk gets a language, a confidence and the top two languages.
  - Detection is limited to the meeting languages, and the user can turn it off or force a route.
  - Labels are per-chunk guesses: the confidence and margin thresholds come from the mixed-speech benchmark, not from assumption.
  - A chunk under 2 seconds inherits the previous label.
  - Results are cached.
  - In CI: 95% or more correct on single-language clips of 3 seconds or more. Cost: Anuvani measured 12.2 s of one CPU thread per audio minute (about 730 s per audio hour); the earlier 60 s per hour target assumed Whisper tiny and was never measured. The lane measures multithreaded cost and keeps it under 15 s per audio minute.
  - On owner audio: a labelled sample of 100 chunks reports accuracy on mixed Hindi and English.
  - Detector decided 2026-11-09: Anuvani INT8 (ADR 0009 (b)). VoxLingua107 ECAPA is rejected (74% of Indian English sent to Hindi).

**M6. Routed recognition** (3 days)
- **Owner audio:** to choose the Hindi route.
- **Deps:** M1, M3, M5. **Files:** `src/core/jobs/stages/transcribe.rs`, `src/core/transcript_segments.rs`.
- **Accept:**
  - Each chunk gets one call, chosen by its route, or by the forced route (for example "Hindi + English mixed") when the user sets one.
  - English chunks reuse Hex's reading.
  - On the GPU tier only, a low-confidence chunk gets a second reading.
  - It writes `transcript.segments.v1.json` with the original text.
  - On a fake engine: 1.15 calls or fewer per chunk, and changing one route re-reads only those chunks.

**M7. Translate with the English skip** (2 days)
- **Deps:** H5, M6. **Files:** `src/core/jobs/stages/translate.rs`.
- **Accept:**
  - English chunks (confidence 0.8 or more) are never sent to translation.
  - An all-English meeting skips the step.
  - Translation is cached per chunk.
  - `text_en` and `text_original` are both kept.
  - The fake harness sees no English chunk.

**M8. EndpointHarness** (3 days)
- **Deps:** H1, S5 (keystore). **Files:** `src/core/harness/endpoint.rs`, `src/core/endpoints.rs`, `tests/support/fake_openai.rs`.
- **Accept:** against a fake server in CI:
  - It probes `/v1/models` and streams `/v1/chat/completions`.
  - It sends `response_format` with a JSON schema; on rejection it falls back to JSON mode, and the output is validated either way.
  - Any OpenAI-compatible URL works, local or remote, per pipeline step (owner decision O1). A remote URL must use https.
  - The API key is read from the OS keystore. A test finds the key in no config file, log line, journal or synced file.
  - Nothing is sent until the user picks an endpoint for a step, and new users start with local providers.
  - A one-time notice per endpoint names the host that receives meeting text, and audio when a speech step uses it. The send waits for the user's yes, and a changed host asks again.
  - ACP and CLI agents stay as they are; the generic endpoint covers every other provider.
  - Timeout and cancel work.

**M9. Local translator runtime** (3 days)
- **Owner audio:** the quality verdict. Owner decision O2 (the user's own agent translates Indian languages) is provisional and is revisited with the M0 results.
- **Deps:** M2, M7. **Files:** `src/core/translate/{mod,ctranslate2}.rs`, behind a `local-translate` cargo feature.
- **Accept:**
  - IndicTrans2 200M Indic to English runs as `runtime:indictrans2-indic-en-200m` after a user click installs it.
  - The hash is checked.
  - In CI: one sentence translates on the CPU runner.

**M10. Settings > Pipeline** (3 days)
- **Deps:** M1, M4. **Files:** `src/ui/settings_pipeline.rs`, a small entry in `src/ui/nav.rs`, `tools/render_settings_build.py` scenes.
- **Accept:**
  - Renders in dark and light at phone width.
  - Eight step rows, the language chips and "Use recommended".
  - The step sheet saves the provider, model and fallback.
  - The routes show for Speech.
  - The language handling choice (detect per chunk, off, forced route) saves to `language_mode`.
  - "Add endpoint" takes a URL and an API key (stored in the keystore) and shows the host notice before first use.

**M11. Settings > Models and "Try on a meeting"** (3 days)
- **Owner audio:** the comparison view replaces the scripts' side-by-side readings.
- **Deps:** M2, M3, M4, M6. **Files:** `src/ui/settings_models.rs`, `src/core/jobs/compare.rs`.
- **Accept:**
  - Search and filter chips work.
  - The licence dialog appears before any install, and a test shows that opening the screen makes no network call.
  - "Add your own" covers GGUF, URL, ACP and CLI.
  - "Try on a meeting" runs two providers on 10 chunks of a chosen meeting and shows them side by side, cached.

**M12. sherpa-onnx recognition runtime, provisional** (3 days)
- **Deps:** M0 (a model that M0 selects but Hex cannot load), M2, H7. **Files:** `src/core/asr/{mod,sherpa}.rs`, `assets/catalog/models.toml`, packaging notes in `docs/architecture/spikes/`.
- **Accept:**
  - `runtime:<id>` speech providers run tested ONNX packs through sherpa-onnx, with each file's `sha256` checked and a download only after a user click.
  - The first pack is the one M0 picks (for example the 150 MB Hinglish Whisper or a 190 MB IndicConformer pack).
  - In CI, one clip transcribes on the CPU runner, and the Windows package size and memory are recorded.
  - The code sits behind a cargo feature and one trait, so a later lane can remove it without touching the router.

**M13. Upstream Hex contribution** (3 days; owner approval before any pull request)
- **Deps:** M0. **Files:** a fork of Hex (not this repo), plus a short design note in `docs/architecture/spikes/hex-upstream.md`.
- **Accept:**
  - Support for [issue #1351](https://github.com/anomalyco/hex/issues/1351): a separate meeting-model setting, reviewed against `src/app_settings/meetings.rs`, `src/meeting/runtime.rs` and the settings UI.
  - An install command that downloads a model without selecting it.
  - Hex loads at least one compact model that M12 runs today, or the note states why it cannot.
  - When these land in a Hex release, a follow-up lane removes M12's runtime for the models Hex now loads, with a migration that keeps the user's routes.

Order: M0 is running now and gates every model choice. M2 and M8 can start now (M8 also needs S5). M1 waits
for H8. M5 waits for H3 and H7. M12 and M13 wait for the M0 results. The UI lanes M10 and M11 come last.

## Phase 3: chat history (ADR 0007)

> **Status on `origin/main`:**
> - **Chats (C1–C3, `#1440`):** Persistent 64-bucket chat store (`src/core/chat_store.rs`,
>   `crates/meetings-domain/src/chat.rs`), the Chats workspace UI (`#1392`), atomic
>   lock-with-append and caller-supplied message ids (`#1449`), and `meetings.chat.v1` JSON /
>   Markdown export, JSON restore, and `--export-chats` (`src/core/chat_export.rs`, `#1440`) are
>   landed.
> - **Projects:** Split project metadata registers (`src/core/project_meta.rs`) and merge chains
>   (`src/core/project_merge.rs`) are landed.
> - **WAL + FTS5 knowledge index (C4, `#1418`):** Disposable SQLite WAL + FTS5 index
>   (`src/core/knowledge_index.rs`, `tests/knowledge_index_wal.rs`,
>   `tests/knowledge_index_maintenance.rs`) is landed.
> - **Local-only Teams / People graph (`#1357`):** People, team, membership, and confirmed
>   meeting-link registers with a read-only graph snapshot (`src/core/graph/`,
>   `src/core/graph_version.rs`) are landed for local-only use; cloud team sync is not built.

**C1. Thread model and migration** (2 days)
- **Deps:** F3. **Files:** `crates/meetings-domain/src/chat.rs`, `src/core/chat.rs`.
- **Accept:** legacy messages become threads with deterministic ids, identical on two simulated devices, and migration is idempotent.

**C2. Provenance capture** (1 day)
- **Deps:** H1, C1. **Accept:** a reported model is stored as reported, otherwise as requested, otherwise unknown.

**C3. Export and import** (1 day)
- **Deps:** C1. **Accept:** JSON and Markdown export per thread and for all threads, `--export-chats`, and a JSON round trip.

**C4. Local FTS5 index** (3 days; widened by [ADR 0010](adr-0010-work-knowledge.md))
- **Deps:** none for a personal-workspace index on `LegacySource`. C1 is needed for chat threads in the index. Each entity kind moves to `StoreSource` after its Store lane: F3 for chat, F4 for meetings, F5 for tasks, memory and checks. Team workspaces wait for a workspace-aware source. **Files:** `src/core/index.rs`, `Cargo.toml` (`rusqlite`, bundled).
- **Accept:**
  - The index rebuilds from its `IndexSource`: `LegacySource` (personal only) now, and the Store one entity kind at a time, each after a parity test.
  - Search covers meetings with transcript passages, tasks, memory records, people, knowledge sources, and chat once C1 lands.
  - There is one index file per workspace, and deleting it loses nothing.
  - The ADR 0010 question set passes in CI, and search p95 is 50 ms or less on the synthetic scene.

**C5. `propose_chat_summary`, local** (2 days)
- **Deps:** C1. **Files:** `src/core/agent_tools.rs`, `src/mcp.rs`, `src/core/config.rs`.
- **Accept:**
  - The tool creates a pending proposal and deduplicates by hash.
  - It is gated by `chat_summaries`.
  - Accepting it creates a thread with provenance.

## Phase 4: tunnel-first hub, `sidenote serve`, and remote MCP (ADR 0003, 0004, 0005)

> **Locked direction (replaces the Worker V3 relay plan):** Sidenote routes remote access through
> owner-managed tunnels straight to **`sidenote serve` / hub** instead of a hosted Worker relay
> service. Supported tunnel routes are:
> - **Tailscale** (private tailnet forwarding to the hub loopback endpoint; do not use Funnel or
>   expose plaintext HTTP).
> - **Cloudflare Tunnel (`cloudflared`)** (outbound tunnel direct to the hub loopback endpoint).
> - **OpenCode Open Tunnel (OpenTunnel, https://github.com/anomalyco/opentunnel)** (direct tunnel
>   route to the hub; no claim is made here that `opencode pair` directly serves arbitrary
>   services).
>
> No deployment commands for those tunnel tools are prescribed here; operators configure their own
> tunnel forwarding.
>
> **Current vs planned:** On `origin/main`, the binary provides `--server --device-role server|hub`
> (headless supervisor) and a Linux loopback-only stateless Streamable HTTP MCP endpoint at
> `http://127.0.0.1:6791/mcp` (`--mcp-port N`), gated to non-Stable, non-Full roles
> (`src/sync_owner.rs:165`, `src/mcp/network.rs:129`), with scoped bearer tokens
> (`--mcp-access grant|revoke`) and `--ops status|logs` (see
> [linux-server.md](../linux-server.md) and [linux-operations.md](../linux-operations.md)). The
> unified `sidenote serve` CLI and broader multi-device hub capabilities (pairing/recovery over
> direct tunnels, team ACLs, and expanded remote MCP beyond the current read-only loopback scope)
> remain planned.
>
> The hosted **V3 Relay API**, its downstream V3 dependencies, **V10 Billing**, and the former
> **paid launch gate** are **retired**. The existing Cloudflare Worker relay stays available only
> as an opt-in Labs preview (see [self-host-relay.md](../self-host-relay.md)).

**T1. `meetings-tools` crate** (3 days; `crates/meetings-tools/` present on `origin/main`)
- **Deps:** F4, F5. **Files:** `crates/meetings-tools/`, `src/mcp.rs`, `src/core/agent_tools.rs`.
- **Accept:** the local tool list JSON snapshot is identical before and after the change, through `LocalBackend`.

**V1. Server skeleton** *(superseded by `--server` / hub supervisor on `origin/main`)*
- **Current:** Headless `server` and `hub` roles run via `sidenote --server --device-role server|hub`
  (see [linux-server.md](../linux-server.md)). The planned `sidenote serve` CLI wraps this hub
  surface without requiring a separate hosted Postgres/Caddy stack.

**V2. Auth interop spike** *(deferred until remote OAuth beyond bearer tokens is planned)*
- **Deps:** owner decision on external OAuth clients. **Files:** `docs/architecture/spikes/auth-interop.md`.
- **Accept:** if OAuth enrollment is added beyond `--mcp-access` bearer tokens, record Claude.ai
  and ChatGPT interop results before selecting an IdP.

**V3. Relay API** *(retired — superseded by direct tunnels to `sidenote serve` / hub)*
- Replaced by direct owner-managed **Tailscale**, **Cloudflare Tunnel (`cloudflared`)**, or
  **OpenCode Open Tunnel (OpenTunnel, https://github.com/anomalyco/opentunnel)** forwarding
  directly to the hub loopback endpoint. No active V3 relay service or downstream V3 dependency
  remains on this roadmap.

**V4. Direct tunnel-to-hub transport** (replaces encrypted Worker relay transport)
- **Deps:** direct hub listener (`sidenote serve` / current `--server` supervisor) and signed
  folder journals (S6) if folder-journal sync moves off Syncthing.
- **Accept:**
  - Two devices connect through **Tailscale**, **Cloudflare Tunnel (`cloudflared`)**, or
    **OpenCode Open Tunnel (OpenTunnel, https://github.com/anomalyco/opentunnel)** directly to the
    hub without a hosted Worker relay.
  - Transport encryption and peer admission are enforced end to end; no unauthenticated endpoint
    is exposed.

**V5. Pairing and recovery** (3 days)
- **Deps:** V4. **Accept:** pairing with the check number works over the direct hub path, and a fresh device restores from the recovery key in CI.

**V6. Revocation and epoch rotation** (2 days)
- **Deps:** V5. **Accept:**
  - After revoke, the removed device cannot read new batches or authenticate to the hub.
  - Stale credentials and grants are rejected immediately.

**V7. Workspace ACL and authorization** (3 days)
- **Deps:** V1 (hub supervisor), local-only graph (`#1357`). **Files:** `src/core/graph/`, hub authorization layer.
- **Accept:**
  - Cross-workspace guessed ids, pagination and search all deny.
  - Authorization is enforced at the hub boundary, not only in the UI.

**V8. Copy to team** (3 days)
- **Deps:** V7, C1. **Files:** `src/core/graph/`, team copy flow.
- **Accept:**
  - The dialog content matches ADR 0003.
  - The transcript is off by default.
  - `copied_from` is set and both labels show.

**V9. Remote MCP** (in progress — loopback read-only endpoint on `origin/main`)
- **Current:** Server and Hub expose stateless Streamable HTTP MCP on Linux at
  `http://127.0.0.1:6791/mcp` (`--mcp-port N`), gated to non-Stable, non-Full roles
  (`src/sync_owner.rs:165`, `src/mcp/network.rs:129`), with scoped bearer tokens
  (`--mcp-access grant|revoke`), intended to be reached over an owner-managed tunnel
  (**Tailscale**, **Cloudflare Tunnel (`cloudflared`)**, or **OpenCode Open Tunnel (OpenTunnel,
  https://github.com/anomalyco/opentunnel)**; see [linux-operations.md](../linux-operations.md)).
- **Remaining:** broader hub capabilities and optional OAuth/write scopes if approved.
- **Accept:**
  - Unauthorized requests return 401 and scope checks hold.
  - Results are scoped to the granted project/workspace.
  - `search` and `fetch` match the local tool snapshot.

**V10. Billing** *(retired)*
- No hosted Worker relay billing gate or paid launch tier is required for direct tunnel-to-hub
  operation.

**Security and readiness gate (replaces former paid launch gate):**
- independent cryptography and security review of direct hub transport, pairing, revocation, and
  scoped MCP authorization (V4 to V9) before recommending unattended remote exposure;
- keep the privacy statement and `SECURITY.md` aligned with the tunnel-first model.

## Phase 5: distribution (ADR 0008)

**D1. Velopack release** (2 days)
- **Deps:** F0. **Files:** `src/main.rs`, `.github/workflows/release.yml`, `Cargo.toml` (`velopack`).
- **Accept:**
  - A tag produces `Setup.exe` and delta packages.
  - CI installs N and updates to N+1 on a clean runner.

**D2. Supply chain** (1 day)
- **Deps:** F0. **Files:** `deny.toml`, `.github/workflows/ci.yml`.
- **Accept:** `cargo-deny` checks licences and advisories, an SBOM is uploaded, and attestations are on.

**D3. Signing** (1 day, plus approval time)
- **Deps:** D1, the privacy gate (S04) and a public repository.
- **Accept:** a signed `Setup.exe` and exe, with the publisher shown in Windows.

**D4. macOS discovery** (2 days, spike, later)
- **Deps:** D1. **Accept:** a written check of Rune, Hex and the platform adapters on macOS, with a port estimate.

## Suggested first three parallel lanes

1. F0 + F1 (CI and the domain crate). F0 is short, so one builder can do both.
2. F6 status files (unblocks the Background UI).
3. H1 harness trait (closes S05 and S11 early).

Then F2, F3 and F4, then S1 and C1 in parallel.
