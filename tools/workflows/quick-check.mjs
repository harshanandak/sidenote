import { execFileSync, spawn } from 'node:child_process';
import { lstatSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

const options = { windowsHide: true, encoding: 'utf8' };
const git = (...args) => execFileSync('git', args, options);
let changed = false;
const fix = process.argv.includes('--fix');
if (process.argv.slice(2).some(arg => arg !== '--fix')) {
  throw new Error('Usage: node tools/workflows/quick-check.mjs [--fix]');
}

function edition(file) {
  for (let dir = dirname(file); ; dir = dirname(dir)) {
    const manifest = join(dir, 'Cargo.toml');
    try {
      const text = readFileSync(manifest, 'utf8');
      const pkg = text.split(/^\s*\[package\]\s*$/m)[1]?.split(/^\s*\[/m)[0];
      const match = pkg?.match(/^\s*edition\s*=\s*["'](\d+)["']/m);
      if (!match) throw new Error('Cannot determine edition from ' + manifest);
      return match[1];
    } catch (error) {
      if (error.code !== 'ENOENT' || dir === '.') throw error;
    }
  }
}

function run(bin, args, input) {
  return new Promise((resolve, reject) => {
    const child = spawn(bin, args, { windowsHide: true });
    const output = [];
    child.stdout.on('data', chunk => output.push(chunk));
    child.stderr.pipe(process.stderr, { end: false });
    child.on('error', reject);
    child.stdin.on('error', reject);
    child.stdin.end(input);
    child.on('close', (code, signal) => {
      if (code !== 0) process.stderr.write(Buffer.concat(output));
      if (code !== 0) reject(new Error(bin + ' exited with ' + (signal ?? code)));
      else resolve(Buffer.concat(output));
    });
  });
}

async function format() {
  const base = git('merge-base', 'origin/main', 'HEAD').trim();
  const paths = git('diff', '--no-renames', '--diff-filter=ACMT', '--name-only', '-z', base, '--', '*.rs')
    + git('ls-files', '--others', '--exclude-standard', '-z', '--', '*.rs');
  const files = [...new Set(paths.split('\0').filter(Boolean))];
  console.log('Changed Rust files:', files.length);
  if (!files.length) return;
  let rustfmt;
  try {
    // rust-toolchain.toml pins a Windows host, which rustup rejects on Linux.
    const toolchain = process.platform === 'linux' ? ['--toolchain', '1.101.0'] : [];
    rustfmt = execFileSync('rustup', ['which', ...toolchain, 'rustfmt'], options).trim();
  } catch (error) {
    throw new Error(files.join(', ') + ': ' + error.message);
  }
  async function worker() {
    while (files.length) {
      const file = files.pop();
      try {
        if (!lstatSync(file).isFile()) throw new Error('expected a regular file');
        const input = readFileSync(file);
        const crlf = input.includes('\r\n');
        const output = await run(rustfmt, ['--edition', edition(file), '--emit', 'stdout'], input);
        if (input.length && !output.length) throw new Error('empty rustfmt output');
        const formatted = Buffer.from(output.toString().replace(/\r?\n/g, crlf ? '\r\n' : '\n'));
        if (input.equals(formatted)) continue;
        if (!fix) throw new Error('needs formatting (run with --fix)');
        writeFileSync(file, formatted);
        changed = true;
      } catch (error) {
        console.error(file + ': ' + error.message);
        process.exitCode = 1;
      }
    }
  }
  await Promise.all(Array.from({ length: Math.min(4, files.length) }, worker));
}

const guard = 'tools/prove_linux_boundaries.py';
const python = process.platform === 'win32' ? 'python' : 'python3';
const scan = () => run(python, ['-I', guard, '.']).then(output => process.stdout.write(output));
const results = await Promise.allSettled([scan(), format()]);
// Formatting can change a sealed line after the concurrent scan has read it.
if (changed) results.push(...await Promise.allSettled([scan()]));
for (const [index, result] of results.entries()) {
  if (result.status === 'rejected') {
    console.error(index !== 1 ? guard : 'Rust formatting', result.reason.message);
    process.exitCode = 1;
  }
}
