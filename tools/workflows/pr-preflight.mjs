#!/usr/bin/env node
// Pre-push gate. Reuses the repository checks; adds only the order and the doc-only guard.
import { execFileSync, spawnSync } from 'node:child_process';
import { parseArgs } from 'node:util';

const USAGE = `Usage: node tools/workflows/pr-preflight.mjs [--base <ref>] [--skip-remote] [--wsl]

  --base <ref>   branch the PR targets (default origin/main)
  --skip-remote  skip the Linux cargo run; refused unless every change is documentation
  --wsl          run the Linux cargo checks in WSL

Commit first: the gate checks what will be pushed.`;

const { values } = parseArgs({
  options: {
    base: { type: 'string', default: 'origin/main' },
    'skip-remote': { type: 'boolean' },
    wsl: { type: 'boolean' },
    help: { type: 'boolean' },
  },
});
if (values.help) {
  console.log(USAGE);
  process.exit(0);
}

const git = (...args) => execFileSync('git', args, { encoding: 'utf8', windowsHide: true }).trim();
const root = git('rev-parse', '--show-toplevel');
const python = process.platform === 'win32' ? 'python' : 'python3';

function fail(message, code = 1) {
  console.error(`pr-preflight: ${message}`);
  process.exit(code);
}

function step(program, args, options = {}) {
  console.log(`\n== ${[program === process.execPath ? 'node' : program, ...args].join(' ')}`);
  const reply = spawnSync(program, args, { cwd: root, stdio: 'inherit', windowsHide: true, ...options });
  if (reply.error) fail(`${program}: ${reply.error.message}`);
  if (reply.status !== 0) fail(`failed at the step above (exit ${reply.status})`, reply.status ?? 1);
}

if (git('status', '--porcelain')) fail('the worktree has uncommitted changes; commit them first', 2);
const base = git('merge-base', values.base, 'HEAD');

if (values['skip-remote']) {
  const code = git('diff', '--name-only', '--no-renames', base, 'HEAD')
    .split('\n')
    .filter(path => path && !path.endsWith('.md') && !path.startsWith('docs/'));
  if (code.length) fail(`--skip-remote is for documentation-only changes; also changed: ${code.slice(0, 5).join(', ')}`, 2);
}

const cargoEnv = process.platform === 'linux'
  ? { ...process.env, RUSTUP_TOOLCHAIN: '1.101.0', CARGO_BUILD_TARGET: 'x86_64-unknown-linux-gnu' }
  : undefined;

step('cargo', ['fmt', '--all', '--', '--check'], cargoEnv ? { env: cargoEnv } : undefined);
step(python, ['-I', 'tools/check.py', '--fast']);
step(python, ['-I', '.github/no_comments_diff.py', base, 'HEAD']);
step(python, ['-I', 'tools/check_upstream_seam.py']);
if (!values['skip-remote']) {
  step(process.execPath, ['tools/workflows/rust-check.mjs', '--clippy', ...(values.wsl ? ['--wsl'] : [])]);
}
console.log('\npr-preflight: passed');
