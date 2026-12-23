#!/usr/bin/env node
// Verify the current worktree with Linux cargo on the hex-meetings box (or WSL).
import { execFileSync, spawnSync } from 'node:child_process';
import { closeSync, copyFileSync, mkdtempSync, openSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseArgs } from 'node:util';

const HOST = 'boxes-hex';
const BOX = 'hex-meetings';
const POWER = process.env.BOXES_POWER;
const SSH_OPTIONS = ['-o', 'BatchMode=yes', '-o', 'ConnectTimeout=15', '-o', 'ServerAliveInterval=30', '-o', 'ServerAliveCountMax=20'];
const USAGE = `Usage: node tools/workflows/rust-check.mjs [--clippy] [--test <filter>] [--wsl]

  --clippy         also run clippy --all-targets -D warnings
  --test <filter>  also run the matching sidenote library tests (box only)
  --wsl            use local WSL instead of ${HOST}

Checks the working tree as it is, including uncommitted and untracked files.`;

const { values } = parseArgs({
  options: { clippy: { type: 'boolean' }, test: { type: 'string' }, wsl: { type: 'boolean' }, help: { type: 'boolean' } },
});
if (values.help) {
  console.log(USAGE);
  process.exit(0);
}
if (values.wsl && values.test !== undefined) fail('--test is not run on the laptop; drop --wsl', 2);

const started = Date.now();
const root = execFileSync('git', ['rev-parse', '--show-toplevel'], { encoding: 'utf8', windowsHide: true }).trim();
const id = `${process.pid}-${started}`;
const ref = `refs/rust-check/${id}`;
const scratch = mkdtempSync(join(tmpdir(), 'rust-check-'));
let status = 1;
try {
  status = main();
} catch (error) {
  console.error(`rust-check: ${error.message}`);
  status = error.status || 1;
} finally {
  spawnSync('git', ['-C', root, 'update-ref', '-d', ref]);
  rmSync(scratch, { recursive: true, force: true });
}
process.exitCode = status;

function fail(message, code = 1) {
  console.error(`rust-check: ${message}`);
  process.exit(code);
}

function git(args, env) {
  return execFileSync('git', ['-C', root, ...args], { encoding: 'utf8', env, windowsHide: true }).trim();
}

function quote(value) {
  return `'${value.replaceAll("'", `'\\''`)}'`;
}

function remote(command, options = {}) {
  const [program, args] = values.wsl
    ? ['wsl.exe', ['-e', 'bash', '-c', command]]
    : ['ssh', [...SSH_OPTIONS, HOST, command]];
  const reply = spawnSync(program, args, { encoding: 'utf8', windowsHide: true, maxBuffer: 16 * 1024 * 1024, ...options });
  if (reply.error) throw new Error(`${program}: ${reply.error.message}`);
  return reply;
}

function output(command, options) {
  const reply = remote(command, options);
  if (reply.status !== 0) {
    throw Object.assign(new Error(`remote command failed (${reply.status}): ${(reply.stderr ?? '').trim()}`), { status: reply.status });
  }
  return (reply.stdout ?? '').trim();
}

function reachable() {
  return remote('true', { timeout: 30_000 }).status === 0;
}

function wake() {
  if (reachable()) return;
  if (!POWER) throw new Error(`${HOST} did not answer; set BOXES_POWER to the path of boxes-power.mjs, or use --wsl`);
  console.log(`${HOST} did not answer; waking ${BOX}`);
  const reply = spawnSync(process.execPath, [POWER, 'wake', '--box', BOX], { stdio: 'inherit', windowsHide: true, timeout: 180_000 });
  if (reply.status !== 0) throw Object.assign(new Error(`could not wake ${BOX}; retry later or use --wsl`), { status: reply.status || 1 });
  const deadline = Date.now() + 120_000;
  while (!reachable()) {
    if (Date.now() > deadline) throw new Error(`${HOST} still unreachable after wake`);
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 5_000);
  }
}

// A commit of the working tree, built in a throwaway index so the real one is untouched.
function snapshot() {
  const index = join(scratch, 'index');
  copyFileSync(resolve(root, git(['rev-parse', '--git-path', 'index'])), index);
  const env = { ...process.env, GIT_INDEX_FILE: index };
  git(['-c', 'core.safecrlf=false', 'add', '-A'], env);
  const tree = git(['write-tree'], env);
  if (tree === git(['rev-parse', 'HEAD^{tree}'])) return git(['rev-parse', 'HEAD']);
  return git(['commit-tree', tree, '-p', 'HEAD', '-m', 'rust-check snapshot']);
}

function main() {
  if (!values.wsl) wake();
  const sha = snapshot();
  const home = values.wsl ? output('echo "$HOME"') : '/home/boxes';
  // Cargo runs whatever this tree holds, so it stays where only the build user can write.
  const cache = `${home}/.cache/sidenote-rust-check`;
  const worktree = `${cache}/wt`;
  const repo = values.wsl ? `${cache}/repo.git` : `${home}/sidenote`;
  const lock = values.wsl ? `${cache}/lock` : `${home}/box-check.lock`;
  // The box-check- prefix is what keeps the box's idle sleeper from suspending a running build.
  const job = values.wsl ? `${cache}/${id}` : `${home}/box-check-rust-check-${id}`;
  output(`mkdir -p -m 700 ${quote(cache)}`);
  if (values.wsl) output(`[ -d ${quote(repo)} ] || git init -q --bare ${quote(repo)}`);

  const base = git(['merge-base', 'HEAD', 'origin/main']);
  const has = commit => remote(`git -C ${quote(repo)} cat-file -e ${commit}^{commit}`).status === 0;
  let bundle = false;
  if (!values.wsl && !has(base)) output(`git -C ${quote(repo)} fetch -q --no-tags origin main`);
  if (!has(sha)) {
    const file = join(scratch, 'snapshot.bundle');
    git(['update-ref', ref, sha]);
    git(['bundle', 'create', file, ref, ...(has(base) ? [`^${base}`] : [])]);
    const handle = openSync(file, 'r');
    try {
      output(`cat > ${quote(`${job}.bundle`)}`, { stdio: [handle, 'pipe', 'pipe'] });
    } finally {
      closeSync(handle);
    }
    bundle = true;
  }

  const steps = [['cargo', 'check', '--workspace', '--locked', '--tests']];
  if (values.clippy) steps.push(['cargo', 'clippy', '--workspace', '--locked', '--all-targets', '--', '-D', 'warnings']);
  const testStep = values.test !== undefined ? ['cargo', 'test', '--locked', '-p', 'sidenote', '--lib', '--', values.test] : null;

  const script = `set -euo pipefail
trap 'rm -f -- ${quote(`${job}.bundle`)} ${quote(`${job}.sh`)} ${quote(`${job}.test.log`)}' EXIT
export PATH=${quote(`${home}/.cargo/bin`)}:$PATH RUSTUP_TOOLCHAIN=stable CARGO_BUILD_TARGET=x86_64-unknown-linux-gnu CARGO_BUILD_JOBS=2
exec 9>${quote(lock)}
flock -n 9 || { echo 'waiting for another build to release the box lock'; flock 9; }
${bundle ? `git -C ${quote(repo)} fetch -q ${quote(`${job}.bundle`)} ${ref}` : ''}
git -C ${quote(repo)} update-ref refs/rust-check/last ${sha}
[ -e ${worktree}/.git ] || git -C ${quote(repo)} worktree add -q --force --detach ${worktree} ${sha}
[ "$(git -C ${worktree} rev-parse --show-toplevel)" = ${worktree} ] || { echo 'unexpected worktree at ${worktree}'; exit 9; }
git -C ${worktree} checkout -q --force --detach ${sha}
git -C ${worktree} clean -qfd
cd ${worktree}
cargo --version
step() {
  from=$SECONDS rc=0
  echo "== $*"
  "$@" 9>&- || rc=$?
  echo "== exit $rc after $((SECONDS - from))s"
  [ $rc -eq 0 ] || exit $rc
}
test_step() {
  local filter=$1 log=${quote(`${job}.test.log`)} from=$SECONDS rc=0
  shift
  # Refresh local workspace crate source mtimes so Cargo cannot reuse a stale
  # .rlib written from another worktree into the shared target-dir.
  find ${worktree}/crates/meetings-domain/src ${worktree}/crates/meetings-tools/src ${worktree}/crates/sidenote-recorder/src ${worktree}/crates/sidenote-sync/src -type f -name '*.rs' -exec touch {} +
  echo "== $*"
  "$@" 9>&- 2>&1 | tee "$log" || rc=$?
  echo "== exit $rc after $((SECONDS - from))s"
  [ $rc -eq 0 ] || exit $rc
  local summary passed failed ignored
  summary=$(awk '
    /^test result: / {
      found = 1
      for (i = 1; i <= NF; i++) {
        if ($i == "passed;") passed += $(i-1)
        if ($i == "failed;") failed += $(i-1)
        if ($i == "ignored;") ignored += $(i-1)
      }
    }
    END {
      if (!found) exit 2
      printf "%d %d %d\\n", passed + 0, failed + 0, ignored + 0
    }
  ' "$log") || { echo "rust-check: no test result summary found for filter '$filter'"; exit 1; }
  read -r passed failed ignored <<< "$summary"
  if [ "$passed" -eq 0 ]; then
    if [ "$ignored" -gt 0 ]; then
      echo "rust-check: test filter '$filter' ran 0 tests ($ignored ignored)"
    else
      echo "rust-check: test filter '$filter' matched 0 tests"
    fi
    exit 1
  fi
  echo "rust-check: $passed test(s) passed for filter '$filter'"
}
${steps.map(step => `step ${step.map(quote).join(' ')}`).join('\n')}
${testStep ? `test_step ${quote(values.test)} ${testStep.map(quote).join(' ')}` : ''}
`;
  output(`cat > ${quote(`${job}.sh`)}`, { input: script });
  const result = remote(`bash ${quote(`${job}.sh`)} 2>&1`, { stdio: 'inherit' }).status ?? 1;
  console.log(`RUST-CHECK head ${sha.slice(0, 8)} rc=${result} elapsed=${Math.round((Date.now() - started) / 1000)}s`);
  return result;
}
