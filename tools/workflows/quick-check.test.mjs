import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

test('quick check covers the working tree and propagates failures', t => {
  const cwd = mkdtempSync(join(tmpdir(), 'quick-check-'));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const opts = { cwd, windowsHide: true, encoding: 'utf8' };
  const git = (...args) => execFileSync('git', args, opts);
  const write = (file, text) => writeFileSync(join(cwd, file), text);
  const script = fileURLToPath(new URL('./quick-check.mjs', import.meta.url));
  function check(status, ...args) {
    const result = spawnSync(process.execPath, [script, ...args], opts);
    assert.equal(result.status, status, result.stdout + result.stderr);
    return result.stderr;
  }

  git('init', '-q');
  mkdirSync(join(cwd, 'tools'));
  write('tools/prove_linux_boundaries.py', 'pass\n');
  copyFileSync(new URL('../../rust-toolchain.toml', import.meta.url), join(cwd, 'rust-toolchain.toml'));
  write('Cargo.toml', '[package]\nedition = "2015"\n');
  for (const file of ['old.rs', 'gone.rs', 'edit.rs', 'staged.rs']) write(file, 'fn x() {}\n');
  git('add', '.');
  git('-c', 'user.name=Test', '-c', 'user.email=test@example.com', 'commit', '-qm', 'base');
  git('update-ref', 'refs/remotes/origin/main', 'HEAD');
  check(0);
  git('rm', '-q', 'gone.rs');
  renameSync(join(cwd, 'old.rs'), join(cwd, 'new name.rs'));
  git('add', '-A');
  write('staged.rs', 'fn staged(){}\n');
  git('add', 'staged.rs');
  write('edit.rs', 'fn edit(){}\n');
  mkdirSync(join(cwd, 'nested'));
  write('nested/Cargo.toml', '[package]\nedition = "2021"\n');
  write('nested/new.rs', 'async fn f(){}\r\n');
  const errors = check(1);
  for (const file of ['staged.rs', 'edit.rs', 'nested/new.rs']) assert.ok(errors.includes(file), errors);
  check(0, '--fix');
  assert.equal(readFileSync(join(cwd, 'nested/new.rs'), 'utf8'), 'async fn f() {}\r\n');
  check(0);
  write('new name.rs', 'fn broken(\n');
  assert.match(check(1, '--fix'), /new name\.rs/);
  write('new name.rs', 'fn x() {}\n');
  write('tools/prove_linux_boundaries.py', 'raise SystemExit(1)\n');
  assert.match(check(1), /prove_linux_boundaries/);
});
