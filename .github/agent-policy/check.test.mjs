import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, chmodSync, rmSync, symlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

const { classify } = await import('./check.mjs').catch((error) => {
  if (error.code !== 'ERR_MODULE_NOT_FOUND') throw error;
  return {};
});
const rules = {
  path: (path) => path.toLowerCase().startsWith('owner') ? [{ rule: 'trust-path', tier: 'owner' }] : [],
  addedLine: (line) => line === 'fixture marker' ? [{ rule: 'sensitive-line', tier: 'flagged' }] : [],
};
const a = 'a'.repeat(40), b = 'b'.repeat(40), z = '0'.repeat(40);
const identity = { base: a, head: b, mergeBase: a, policyBlob: a, target: 'dev' };
function added(path, lines) {
  const body = lines.map((line) => `+${line}\n`).join('');
  return {
    raw: `:000000 100644 ${z} ${b} A\0${path}\0`,
    numstat: `${lines.length}\t0\t${path}\0`,
    patch: `diff --git a/${path} b/${path}\nnew file mode 100644\nindex ${z}..${b}\n` +
      `--- /dev/null\n+++ b/${path}\n@@ -0,0 +1,${lines.length} @@\n${body}`,
  };
}
function input(...files) {
  return Object.assign({}, identity, ...['raw', 'numstat', 'patch'].map((key) => ({
    [key]: Buffer.from(files.map((file) => file[key]).join('')),
  })));
}
const evaluate = (data) => {
  assert.equal(typeof classify, 'function', 'the base must provide a deterministic classifier');
  return classify(data, rules);
};

test('clean, flagged and owner output contain no line contents', () => {
  const data = input(added('readme.md', ['ordinary']), added('src.rs', ['ordinary']));
  assert.deepEqual(evaluate(data), {
    schemaVersion: 1, verdict: 'clean', exitCode: 0, base: a, head: b,
    merge_base: a, policy_blob: a, target: 'dev', changed_lines: 2, files: 2, findings: [],
  });
  const flagged = evaluate(input(added('src.rs', ['fixture marker'])));
  assert.equal(flagged.exitCode, 1);
  assert.equal(flagged.verdict, 'flagged');
  assert.ok(!JSON.stringify(flagged).includes('fixture marker'));
  const owner = evaluate(input(added('OWNER.md', ['fixture marker'])));
  assert.equal(owner.exitCode, 2);
  assert.equal(owner.verdict, 'owner');
  assert.deepEqual(owner.findings.map(({ rule }) => rule), ['sensitive-line', 'trust-path']);
});

test('600 changed lines and 25 distinct paths are inclusive limits', () => {
  for (const n of [599, 600, 601]) {
    const actual = evaluate(input(added('src.rs', Array(n).fill('ordinary'))));
    assert.equal(actual.changed_lines, n);
    assert.equal(actual.verdict, n > 600 ? 'flagged' : 'clean');
  }
  for (const n of [24, 25, 26]) {
    const actual = evaluate(input(...Array.from({ length: n }, (_, i) => added(`${i}.rs`, ['ordinary']))));
    assert.equal(actual.files, n);
    assert.equal(actual.verdict, n > 25 ? 'flagged' : 'clean');
  }
});

test('deletions count toward churn and hunk offsets account for earlier edits', () => {
  for (const deleted of [598, 599]) {
    const changes = '-ordinary\n'.repeat(deleted);
    const result = evaluate(input({
      raw: `:100644 100644 ${a} ${b} M\0src.rs\0`,
      numstat: `2\t${deleted}\tsrc.rs\0`,
      patch: `diff --git a/src.rs b/src.rs\nindex ${a}..${b} 100644\n--- a/src.rs\n+++ b/src.rs\n` +
        `@@ -1,${deleted} +1 @@\n${changes}+replacement\n@@ -${deleted + 5},0 +7 @@\n+another\n`,
    }));
    assert.equal(result.changed_lines, deleted + 2);
    assert.equal(result.verdict, deleted === 598 ? 'clean' : 'flagged');
  }
});

test('malformed, mismatched, traversing, empty and oversized input blocks', () => {
  const good = input(added('src.rs', ['ordinary']));
  for (const bad of [input(), input(added('../src.rs', ['ordinary'])), input(added('X:/src.rs', ['ordinary'])),
    { ...good, base: 'main' }, { ...good, raw: good.raw.subarray(0, -1) },
    { ...good, raw: Buffer.from([0xff, 0]) }, { ...good, patch: Buffer.alloc(4 * 1024 * 1024 + 1) },
    { ...good, numstat: Buffer.from('2\t0\tsrc.rs\0') },
    { ...good, numstat: Buffer.from('0\t0\tsrc.rs\0'),
      patch: good.patch.subarray(0, good.patch.indexOf('--- ')) },
    input(added('src.rs', ['ordinary']), added('src.rs', ['duplicate'])),
    { ...good, patch: Buffer.from(good.patch.toString().replace('@@ -', '@@@ -')) },
    { ...good, patch: Buffer.from(good.patch.toString().replace('+++ b/src.rs', '+++ b/other.rs')) },
    { ...good, patch: Buffer.from(good.patch.toString().replace(b, a)) },
    { ...good, patch: Buffer.concat([good.patch, Buffer.from('+unexpected\n')]) },
  ]) {
    const result = evaluate(bad);
    assert.equal(result.verdict, 'BLOCK', JSON.stringify(result));
    assert.equal(result.exitCode, 3);
  }
});

test('real Git metadata handles copy, rename, delete, mode, binary and Unicode paths', (t) => {
  const repo = mkdtempSync(join(tmpdir(), 'policy-fixture-'));
  t.after(() => rmSync(repo, { recursive: true, force: true }));
  const git = (...args) => execFileSync('git', ['-C', repo, '-c', 'core.quotePath=true', ...args], {
    env: { ...process.env, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null' },
  });
  const write = (path, content) => writeFileSync(join(repo, path), content);
  git('init', '-q');
  for (const [name, value] of [['user.name', 'fixture'], ['user.email', 'fixture@example.invalid'],
    ['core.filemode', 'true']]) git('config', name, value);
  const rename = 'Owner é \t"old".rs', copy = 'owner-copy.rs', deleted = 'owner-deleted.rs';
  for (const [path, text] of [[rename, 'rename me'], [copy, 'copy me'], [deleted, 'remove me'],
    ['visible é.rs', 'before\u202e\nctx\u2066\n'], ['bidi\u202e.rs', 'metadata before\n'],
    ['pointer.rs', 'replace with symlink\n'], ['bin.dat', '\0before'], ['mode.dat', '\0mode']]) write(path, text);
  git('add', '.');
  git('commit', '-qm', 'base');
  git('mv', rename, 'neutral é.rs');
  git('rm', '-q', deleted, 'pointer.rs');
  symlinkSync('visible é.rs', join(repo, 'pointer.rs'));
  chmodSync(join(repo, 'mode.dat'), 0o755);
  write('copy-target.rs', 'copy me');
  write('visible é.rs', 'after\nctx\u2066\n');
  write('bidi\u202e.rs', 'metadata after\n');
  write('bin.dat', '\0after');
  write('empty.rs', '');
  git('add', '.');
  const diff = (...args) => git('diff', '--cached', '--no-ext-diff', '--no-textconv', '--no-color',
    '--src-prefix=a/', '--dst-prefix=b/', '-M', '-C', '--find-copies-harder', ...args);
  const data = { ...identity, raw: diff('--raw', '--no-abbrev', '-z'), numstat: diff('--numstat', '-z'),
    patch: diff('--patch', '--full-index') };
  assert.match(data.raw.toString(), / R100\0/);
  assert.match(data.raw.toString(), / C100\0/);
  const result = evaluate(data);
  assert.equal(result.verdict, 'owner', JSON.stringify(result));
  assert.deepEqual(result.findings.filter(({ rule }) => rule === 'trust-path').map(({ path }) => path),
    [rename, copy, deleted]);
  assert.deepEqual(result.findings.map(({ rule }) => rule),
    ['binary', 'binary', 'executable-mode', 'invisible', 'invisible', 'symlink', 'trust-path', 'trust-path', 'trust-path']);
  assert.ok(result.findings.some(({ path }) => path === 'bidi\\u202e.rs'));
  assert.equal(result.files, 11);
  assert.equal(result.changed_lines, 7);
});

test('added invisible characters flag, but ordinary visible Unicode does not', () => {
  for (const text of ['tréma', '字']) assert.equal(evaluate(input(added('src.rs', [text]))).verdict, 'clean');
  for (const code of [0x00ad, 0x200b, 0x202e, 0x2064, 0x2069, 0xfeff]) {
    const result = evaluate(input(added('src.rs', [`a${String.fromCodePoint(code)}b`])));
    assert.deepEqual(result.findings, [{ rule: 'invisible', tier: 'flagged', path: 'src.rs' }]);
  }
});
