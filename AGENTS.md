# Agent front door

The few things an agent otherwise gets wrong in this repo. Every flag below
is used in `tools/render_settings_build.py`, `tools/perf/README.md`, or
`src/desktop.rs`; check there before inventing a new one.

## Mini-workflows

Use these before hand-writing remote build or preflight commands
([runbook](docs/workflows/README.md)).

| Need | Command |
| --- | --- |
| Check changed Rust files and Linux boundaries | `node tools/workflows/quick-check.mjs` (add `--fix` to format) |
| Linux `cargo check` on the box | `node tools/workflows/rust-check.mjs` |
| Add clippy or library tests | `... --clippy`, `... --test <filter>` |
| Gate a committed branch before push | `node tools/workflows/pr-preflight.mjs` |

**Discover → Script → Register:** put any recurring friction or more than 2x
speedup into `tools/workflows/`, its runbook entry and this table together in a
PR of their own, not an unrelated PR.

## Render one scene headless

List the scenes the binary knows:

```
sidenote --list-scenes
```

Each `--scene` launch requires an isolated `--data-dir` to keep fixture writes out of your profile.

Render one scene offscreen (no desktop window). `--snap`/`--tree` are
headless args, so they bypass the desktop lock and reconciliation
(`src/desktop.rs`, `headless_args`):

```
sidenote --data-dir "$(mktemp -d)" --scene settings-general --snap a.png --tree a.json --theme dark --size 1280x900
```

`--theme` takes `dark` or `light`; `--size` is `WIDTHxHEIGHT`. The batch
renderer passes the same exe flags plus `--scale 1`
(`tools/render_settings_build.py`). For a scripted interaction, add an
events file and a marker, as the perf loop does:

```
sidenote --data-dir "$(mktemp -d)" --scene perf-home --script tools/perf/home.json --at mark:end --fps 60 --scale 1
```

## Snap a set of scenes

`tools/snap-set.py` renders each named scene in dark and light, writes the
`--tree` JSON on the dark render only, and passes `--size` through:

```
python3 tools/snap-set.py --out artifacts/snap-set --size 1280x900 settings-general perf-home
```

Output per scene: `<scene>-dark.png`, `<scene>-dark.json`, `<scene>-light.png`.
It drives the direct exe flags above because `render_settings_build.py
--only` names render-page jobs (fixed sizes and heights, fixture state),
not arbitrary scene names, and it has no `--size` flag.

For those fixture-backed release renders, use the batch tool directly and
validate names first (see `--only`/`--validate-only` in its `main`):

```
python3 tools/render_settings_build.py --only general --validate-only
python3 tools/render_settings_build.py --only general --output artifacts/settings-build
```

## Frame-profile perf loop (Linux boxes only)

Never run this on the Windows laptop: `tools/perf/README.md` builds
`x86_64-unknown-linux-gnu` and runs under `xvfb-run`. Condensed loop —
the README has the exact box paths:

```
flock /home/boxes/box-check.lock cargo build --release --locked -j2 \
  --target x86_64-unknown-linux-gnu --features rune/frame-profile --bin sidenote
BIN=$PWD/target/x86_64-unknown-linux-gnu/release/sidenote
RUNE_FRAME_LOG=/tmp/opencode/w5perf/home.jsonl \
  xvfb-run -a $BIN --data-dir /tmp/opencode/w5perf/data \
  --scene perf-home --script tools/perf/home.json --at mark:end --fps 60 --scale 1
python3 tools/perf/stats.py /tmp/opencode/w5perf/home.jsonl perf-home
```

Repeat with `perf-ask`/`ask.json` and `perf-meeting`/`meeting.json`;
`stats.py` reports p50/p95 excluding frame 1. Separately, the built-in
rune-perf recorder writes `logs/perf/perf.json` snapshots and `perf.log`
anomaly lines under the state directory (`src/ui/perf.rs` header) — do
not confuse that with the `RUNE_FRAME_LOG` jsonl above.

## Port a change from Hex

Start in a clean worktree on the latest `main`:

```
python3 tools/hex_sync.py status       # Hex PRs since the cursor, by class
python3 tools/hex_sync.py apply 4107   # new branch; lands what fits, lists the rest
python3 tools/hex_sync.py mark 4107 ported   # or: skipped --note "why"
```

`apply` records the PR itself when nothing is left to do by hand; it never
commits. Most ported files have been rewritten, so expect `adapt-seam`. Decisions
live in `UPSTREAM_SYNC_STATE.toml`; a newly ported Hex file also needs a
`[[files]]` entry in `UPSTREAM_MANIFEST.toml`. `drift` ranks the ported files with
the most Sidenote-only code. Port crates must not use the app's `src/core` or
`src/ui`; put Sidenote-specific behaviour in `src/`. CI checks that with
`tools/check_upstream_seam.py`.

## Reuse enforcement

Before coding new infrastructure or adding a dependency, record three rows:

| Option | Evidence |
| --- | --- |
| Reuse | Check existing SideNote modules and Hex ports in `UPSTREAM_MANIFEST.toml` first. |
| Borrow | Identify an upstream pattern or crate. After adding it, run `cargo deny check advisories` (the only check `deny.toml` configures); for an ASR-only crate add `--manifest-path crates/sidenote-asr/Cargo.toml`, since that is a separate workspace. |
| Build | Name the gap that justifies custom code, or mark it unnecessary. |

## Traps

- **A scene is a fixture, not end-to-end proof.** Perf scenes synthesize
  state in memory and run only inside a headless `--scene`
  (`tools/perf/README.md`); headless rendering does not call the desktop
  frame hook and cannot validate presentation (`docs/response-times.md`).
- **Rune is pinned at `979e013d`** (`Cargo.toml`/`Cargo.lock`,
  `rev=979e013df78e6d735e93a76376e48c7a0855da20`). Check APIs with
  `git show 979e013d:<path>` in a rune checkout, not upstream HEAD.
- **Keep UI-only PRs under `src/ui/`** (`assets/fonts/` and
  `assets/icon/` also count) so `.github/ci_changes.py` classifies them
  `full_rust=false` for a main PR and uses the reduced shards; one path
  outside those dirs flips the full matrix.
- **PRs target `main`.** There is no `dev` branch.
