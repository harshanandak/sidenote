import { createHash } from 'node:crypto';
import { TextDecoder } from 'node:util';

export const MAX_INPUT_BYTES = 4 * 1024 * 1024;
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const modes = new Set(['000000', '100644', '100755', '120000', '160000']);
const tiers = ['clean', 'flagged', 'owner'];
const bidi = /[\u200e\u200f\u202a-\u202e\u2066-\u2069]/u;
const invisible = /[\u00ad\u200b-\u200f\u202a-\u202e\u2060-\u2064\u2066-\u2069\ufeff]/u;
const quotes = { 7: '\\a', 8: '\\b', 9: '\\t', 10: '\\n', 11: '\\v', 12: '\\f', 13: '\\r', 34: '\\"', 92: '\\\\' };

function requireValid(condition) {
  if (!condition) throw new Error('invalid policy input');
}

function fields(text, separator) {
  requireValid(text.endsWith(separator));
  return text.slice(0, -1).split(separator);
}

function pathName(path) {
  requireValid(path && Buffer.byteLength(path) <= 4096 && !/[:\\]/u.test(path) &&
    path.split('/').every((part) => part && !/[ .]$/u.test(part) && part.toLowerCase() !== '.git'));
  return path;
}

// Compare against Git's quotePath=true spelling of the authoritative NUL-delimited path.
function quote(path) {
  let quoted = false;
  let result = '';
  for (const byte of Buffer.from(path)) {
    const escaped = quotes[byte] ?? (byte < 32 || byte >= 127 ? `\\${byte.toString(8).padStart(3, '0')}` : null);
    quoted ||= escaped !== null;
    result += escaped ?? String.fromCharCode(byte);
  }
  return quoted ? `"${result}"` : result;
}

function rawEntries(raw, hash, zero) {
  const parts = fields(raw, '\0');
  const entries = [];
  const changed = new Set();
  for (let i = 0; i < parts.length;) {
    const match = /^:(\d{6}) (\d{6}) ([a-f\d]+) ([a-f\d]+) ([ADMT]|[RC]\d{3})$/.exec(parts[i++]);
    requireValid(match);
    const [, oldMode, newMode, oldOid, newOid, code] = match;
    const status = code[0];
    const paired = status === 'R' || status === 'C';
    const oldPath = pathName(parts[i++]);
    const newPath = paired ? pathName(parts[i++]) : oldPath;
    requireValid(modes.has(oldMode) && modes.has(newMode) && hash.test(oldOid) && hash.test(newOid));
    requireValid((oldMode === '000000') === (status === 'A') && (oldOid === zero) === (status === 'A') &&
      (newMode === '000000') === (status === 'D') && (newOid === zero) === (status === 'D'));
    if (!'AD'.includes(status)) requireValid((status === 'T') === (oldMode.slice(0, 2) !== newMode.slice(0, 2)));
    requireValid(paired ? oldPath !== newPath && Number(code.slice(1)) <= 100 : oldMode !== newMode || oldOid !== newOid);
    if (paired && oldOid === newOid) requireValid(code.slice(1) === '100');
    for (const path of status === 'R' ? [oldPath, newPath] : [newPath]) {
      requireValid(!changed.has(path));
      changed.add(path);
    }
    entries.push({ oldMode, newMode, oldOid, newOid, status, paired, score: Number(code.slice(1)), oldPath, newPath });
  }
  return entries;
}

function number(value) {
  const n = Number(value);
  requireValid(Number.isSafeInteger(n));
  return n;
}

function textHunks(lines, cursor, before, after, inspect) {
  const label = (rendered) => rendered.includes(' ') ? `${rendered}\t` : rendered;
  requireValid(lines[cursor++] === `--- ${label(before)}` && lines[cursor++] === `+++ ${label(after)}`);
  let added = 0, deleted = 0, oldEnd = 0, newEnd = 0;
  let oldEof = false, newEof = false;
  do {
    const hunk = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(?: .*)?$/.exec(lines[cursor++]);
    requireValid(hunk);
    let oldLeft = number(hunk[2] ?? '1'), newLeft = number(hunk[4] ?? '1');
    const oldStart = number(hunk[1]) - Number(oldLeft > 0), newStart = number(hunk[3]) - Number(newLeft > 0);
    requireValid(oldStart >= oldEnd && oldStart - oldEnd === newStart - newEnd && oldLeft + newLeft > 0);
    oldEnd = oldStart + oldLeft;
    newEnd = newStart + newLeft;
    requireValid(Number.isSafeInteger(oldEnd) && Number.isSafeInteger(newEnd));
    inspect(' ', hunk[0]);
    const changesBefore = added + deleted;
    while (oldLeft || newLeft) {
      const line = lines[cursor++];
      const prefix = line?.[0];
      requireValid(prefix === ' ' || prefix === '+' || prefix === '-');
      if (prefix !== '+') requireValid(!oldEof && oldLeft-- > 0);
      if (prefix !== '-') requireValid(!newEof && newLeft-- > 0);
      added += Number(prefix === '+');
      deleted += Number(prefix === '-');
      inspect(prefix, line.slice(1));
      if (lines[cursor] === '\\ No newline at end of file') {
        oldEof ||= prefix !== '+';
        newEof ||= prefix !== '-';
        cursor++;
      }
    }
    requireValid(added + deleted > changesBefore);
  } while (lines[cursor]?.startsWith('@@ '));
  return { cursor, added, deleted };
}

function patchEntry(lines, cursor, entry, inspect, emptyBlob) {
  const { oldMode, newMode, oldOid, newOid, status, score, oldPath, newPath } = entry;
  const a = quote(`a/${oldPath}`), b = quote(`b/${newPath}`);
  const before = status === 'A' ? '/dev/null' : a, after = status === 'D' ? '/dev/null' : b;
  const expect = (line) => requireValid(lines[cursor++] === line);
  expect(`diff --git ${a} ${b}`);
  if (status === 'A') expect(`new file mode ${newMode}`);
  else if (status === 'D') expect(`deleted file mode ${oldMode}`);
  else if (oldMode !== newMode) {
    expect(`old mode ${oldMode}`);
    expect(`new mode ${newMode}`);
  }
  if (status === 'R' || status === 'C') {
    const operation = status === 'R' ? 'rename' : 'copy';
    expect(`similarity index ${score}%`);
    expect(`${operation} from ${quote(oldPath)}`);
    expect(`${operation} to ${quote(newPath)}`);
  }
  if (oldOid !== newOid) expect(`index ${oldOid}..${newOid}${oldMode === newMode ? ` ${oldMode}` : ''}`);
  const binary = lines[cursor] === `Binary files ${before} and ${after} differ`;
  if (binary) {
    requireValid(oldOid !== newOid);
    cursor++;
  }
  if (lines[cursor]?.startsWith('--- ') && oldOid !== newOid && !binary) {
    return { ...textHunks(lines, cursor, before, after, inspect), binary };
  }
  requireValid(binary || oldOid === newOid || (status === 'A' && newOid === emptyBlob) ||
    (status === 'D' && oldOid === emptyBlob));
  return { cursor, added: 0, deleted: 0, binary };
}

// Git acquisition and SHA availability/freshness are the caller's responsibility.
// Inputs are Buffers from one full-index, no-textconv/no-ext-diff comparison, with
// standard a/ and b/ prefixes, default hunk indicators and no binary payloads.
export function classify(input, rules) {
  try {
    const { raw, numstat, patch, base, head, mergeBase, policyBlob, target } = input;
    const streams = [raw, numstat, patch];
    requireValid(streams.every(Buffer.isBuffer) && streams.reduce((n, s) => n + s.length, 0) <= MAX_INPUT_BYTES);
    requireValid(typeof head === 'string' && [40, 64].includes(head.length));
    const hash = new RegExp(`^[a-f0-9]{${head.length}}$`, 'u');
    const zero = '0'.repeat(head.length);
    const emptyBlob = createHash(head.length === 40 ? 'sha1' : 'sha256').update('blob 0\0').digest('hex');
    requireValid([base, head, mergeBase, policyBlob].every((oid) => typeof oid === 'string' && hash.test(oid) && oid !== zero));
    requireValid(typeof target === 'string' && /^[a-zA-Z0-9._/-]{1,255}$/u.test(target));
    requireValid(typeof rules.path === 'function' && typeof rules.addedLine === 'function');
    const [rawText, statsText, patchText] = streams.map((stream) => decoder.decode(stream));
    requireValid(!patchText.includes('\0'));
    const entries = rawEntries(rawText, hash, zero);
    const stats = fields(statsText, '\0'), lines = fields(patchText, '\n');
    const paths = new Set(), findings = new Map();
    let line = 0, stat = 0, changed_lines = 0, rank = 0;
    const find = (rule, tier = 'flagged', path) => {
      const level = tiers.indexOf(tier);
      requireValid(level > 0 && typeof rule === 'string' && /^[a-z][a-z0-9-]{0,63}$/u.test(rule));
      path = path?.replace(/[\u200e\u200f\u202a-\u202e\u2066-\u2069]/gu,
        (character) => `\\u${character.charCodeAt(0).toString(16)}`);
      const finding = path === undefined ? { rule, tier } : { rule, tier, path };
      findings.set(JSON.stringify([rule, path, tier]), finding);
      rank = Math.max(rank, level);
    };
    for (const entry of entries) {
      const { oldPath, newPath, oldMode, newMode, paired, status } = entry;
      for (const path of new Set([oldPath, newPath])) {
        if (!paths.has(path)) for (const { rule, tier } of rules.path(path)) find(rule, tier, path);
        paths.add(path);
        if (bidi.test(path)) find('invisible', 'flagged', path);
      }
      const row = /^(\d+|-)\t(\d+|-)\t([\s\S]*)$/u.exec(stats[stat++] ?? '');
      requireValid(row && (row[1] === '-') === (row[2] === '-'));
      requireValid(paired ? row[3] === '' && stats[stat++] === oldPath && stats[stat++] === newPath : row[3] === oldPath);
      if (oldMode !== newMode && [oldMode, newMode].includes('100755')) find('executable-mode', 'flagged', newPath);
      if ([oldMode, newMode].includes('120000')) find('symlink', 'flagged', newPath);
      if ([oldMode, newMode].includes('160000')) find('gitlink', 'flagged', newPath);
      const inspect = (prefix, text) => {
        if ((prefix === '+' ? invisible : bidi).test(text)) find('invisible', 'flagged', prefix === '-' ? oldPath : newPath);
        if (prefix === '+') for (const { rule, tier } of rules.addedLine(text, newPath)) find(rule, tier, newPath);
      };
      const parts = status === 'T' ? [
        { ...entry, status: 'D', newMode: '000000', newOid: zero },
        { ...entry, status: 'A', oldMode: '000000', oldOid: zero },
      ] : [entry];
      let added = 0, deleted = 0, binary = row[1] === '-' && entry.oldOid === entry.newOid;
      for (const part of parts) {
        const result = patchEntry(lines, line, part, inspect, emptyBlob);
        line = result.cursor;
        added += result.added;
        deleted += result.deleted;
        binary ||= result.binary;
      }
      requireValid(binary === (row[1] === '-'));
      if (binary) find('binary', 'flagged', newPath);
      else requireValid(added === number(row[1]) && deleted === number(row[2]));
      changed_lines += added + deleted;
    }
    requireValid(line === lines.length && stat === stats.length);
    if (changed_lines > 600) find('changed-lines-limit');
    if (paths.size > 25) find('changed-paths-limit');
    return { schemaVersion: 1, verdict: tiers[rank], exitCode: rank, base, head, merge_base: mergeBase,
      policy_blob: policyBlob, target, changed_lines, files: paths.size,
      findings: [...findings.keys()].sort().map((key) => findings.get(key)) };
  } catch {
    return { schemaVersion: 1, verdict: 'BLOCK', exitCode: 3, findings: [{ rule: 'invalid-input' }] };
  }
}
