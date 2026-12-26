# Mini-workflows

Run these from the repository root. They need Node 18.3 or newer.

## Check changed files while editing

Run `node tools/workflows/quick-check.mjs` from the root after fetching
`origin/main`. It scans Linux boundaries while up to four rustfmt processes
check Rust files changed since the merge base, including staged, unstaged
and untracked files. It reads the working copy, so stage any fixes yourself.
Add `--fix` to format those files and recheck boundaries after writes.
Requires Git, Python and rustup with rustfmt installed. Keep running the
full preflight before pushing.

## Check Rust on Linux

```sh
node tools/workflows/rust-check.mjs                      # cargo check --tests
node tools/workflows/rust-check.mjs --clippy             # plus clippy -D warnings
node tools/workflows/rust-check.mjs --test core::notes:: # plus matching library tests
node tools/workflows/rust-check.mjs --wsl                # local WSL instead of the box
```

- It checks the working tree as it is, including uncommitted and untracked files.
- It uses `ssh boxes-hex`. If that does not answer, set `BOXES_POWER` to the
  path of `boxes-power.mjs` to wake the `hex-meetings` box, or use `--wsl`.
- On the box it works only in the detached worktree
  `~/.cache/sidenote-rust-check/wt`. The main checkout's files and branch are not
  touched.
- It holds `/home/boxes/box-check.lock`, so it waits behind another build. It
  uses the box's shared target directory and two build jobs, and refreshes
  tracked file timestamps after checkout so Cargo does not reuse stale
  artifacts from another worktree.
- It exits with the failing cargo command's status, or 0. `--test <filter>`
  also exits non-zero when the filter matches or runs 0 tests, and prints the
  passing test count. The last line reports the checked commit, status and
  elapsed time.
- This is a Linux check with default features. It does not compile
  Windows-only code or the `asr-runtime` feature; CI covers both.
- `--wsl` needs the Rust 1.101.0 toolchain and the Linux build packages in WSL. It
  refuses `--test`.

## Gate a branch before pushing

```sh
node tools/workflows/pr-preflight.mjs
node tools/workflows/pr-preflight.mjs --skip-remote  # documentation-only changes
```

Commit first. It stops at the first failure and runs, in order:
`cargo fmt --check`, `tools/check.py --fast`, the added-comment check, the
upstream seam check, then `rust-check.mjs --clippy`. `--skip-remote` is refused
when a changed file is outside `docs/` and is not Markdown. Use `--base <ref>`
for a stacked branch.

`tools/check.py` without `--fast` remains the full local check described in
[CONTRIBUTING.md](../../CONTRIBUTING.md#checks-before-a-pull-request).

## Batch pull requests

Open one cohesive pull request per screen or area. Put related fixes for that
screen together so they share one CI run. Keep unrelated areas apart.

## Keep CI runners free

- Batch commits and push once, after the preflight passes.
- A new push to a pull request cancels its older `CI` run.
- `CI` runs on `main` and in the merge queue are not cancelled.
  `tools/ci_cache_contract.py` enforces that only pull requests cancel.
- A new workflow needs a `concurrency` group. Cancel superseded runs unless the
  job publishes or writes something that must finish.

## Discover, script, register

When the same friction recurs, or you find a way to make a step more than twice
as fast, put it in a script under `tools/workflows/`, describe it here and add it
to the table in [AGENTS.md](../../AGENTS.md#mini-workflows) together in a pull
request of their own, not an unrelated pull request.
