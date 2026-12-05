import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";

const policy = fileURLToPath(new URL("./check.ts", import.meta.url));
const git = (cwd, ...args) => execFileSync("git", args, { cwd, encoding: "utf8" }).trim();
const lines = (count) => "ordinary line\n".repeat(count);

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), "sidenote-policy-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  git(dir, "init", "-q");
  git(dir, "config", "user.name", "Policy Tests");
  git(dir, "config", "user.email", "policy@example.invalid");
  const write = (file, value) => {
    const path = join(dir, file);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, value);
  };
  const commit = () => {
    git(dir, "add", "-A");
    git(dir, "commit", "-qm", "fixture", "--allow-empty");
    return git(dir, "rev-parse", "HEAD");
  };
  return {
    dir, write, commit,
    drop: (file) => rmSync(join(dir, file)),
    move: (from, to) => renameSync(join(dir, from), join(dir, to)),
  };
}

function classify(cwd, base, head, verdict, script = policy) {
  const result = spawnSync(process.execPath, [script, base, head], { cwd, encoding: "utf8" });
  assert.ifError(result.error);
  assert.equal(result.status, { clean: 0, flagged: 1, owner: 2 }[verdict], result.stderr + result.stdout);
  const report = JSON.parse(result.stdout);
  assert.equal(report.verdict, verdict);
  return report;
}

const ownerPaths = [
  ".github/config.txt", "CODEOWNERS", "docs/CODEOWNERS", "tools/pack_release.ps1",
  "src/main.rs", "src/updates_windows.rs", "src/updates_windows/install.rs",
  "tools/release_publish.sh", "tools/release_update_proof.ps1", "tools/pack_linux.py",
  "assets/hex-dependency.json", "src/hex_install.rs", "tools/qualify_hex_artifact_signature.ps1",
  "src/core/annotations/media.rs", "src/core/annotations/note.rs", "src/core/meeting_router/hex.rs",
  "src/hex_engine.rs", "src/hex_probe.rs", "src/mcp/access.rs", "src/mcp/network.rs",
  "src/service/speech/listener.rs", "relay/src/index.ts", "crates/sidenote-sync/src/identity.rs", "SECURITY.md",
];
const flaggedPaths = [
  "crates/sidenote-sync/src/store.rs", "crates/sidenote-sync/src/wire.rs",
  "relay/migrations/0001-init.sql", "relay/wrangler.toml", "relay/harness/wrangler.toml",
  "src/core/sync_state.rs", "src/core/notes/schema.rs", "Cargo.toml", "Cargo.lock",
  ".cargo/config.toml", "crates/sidenote-sync/.cargo/config.toml", "build.rs",
  "crates/sidenote-sync/vendor/spake2/Cargo.toml", "crates/sidenote-sync/vendor/spake2/Cargo.lock",
];
const linesByRule = [
  ["Command::new(program)", "process spawning"],
  ["spawnSync(program)", "process spawning"],
  ["unsafe { operation() }", "unsafe code"],
  ['std::env::var_os("EXAMPLE_TOKEN")', "secret environment read"],
  ["process.env.EXAMPLE_PASSWORD", "secret environment read"],
  ["client.fetch(endpoint)", "network API"],
  ["std::net::TcpStream::connect(addr)", "network API"],
  ['const url = "https://example.invalid";', "new URL"],
];

for (const [tier, paths] of [
  ["clean", ["README.md", "src/main_test.rs", "src/core/annotations/notebook.rs", "relay/src/index.test.ts"]],
  ["flagged", flaggedPaths],
  ["owner", ownerPaths],
]) {
  test(tier + " paths", (t) => {
    const repo = fixture(t);
    const base = repo.commit();
    for (const path of paths) repo.write(path, lines(1));
    const report = classify(repo.dir, base, repo.commit(), tier);
    assert.deepEqual(report.files, [...paths].sort());
    assert.deepEqual(report.findings.map(({ file }) => file).sort(), tier === "clean" ? [] : report.files);
  });
}

test("owner outranks flagged paths and JS/Rust added-line signals", (t) => {
  const repo = fixture(t);
  const base = repo.commit();
  repo.write("SECURITY.md", lines(1));
  repo.write("Cargo.toml", lines(1));
  for (const [i, [line]] of linesByRule.entries()) repo.write("example-" + i, line + "\n");
  const report = classify(repo.dir, base, repo.commit(), "owner");
  assert.ok(report.findings.some(({ tier, file }) => tier === "flagged" && file === "Cargo.toml"));
  for (const [i, [, rule]] of linesByRule.entries()) {
    assert.ok(report.findings.some((finding) => finding.tier === "flagged" && finding.file === "example-" + i &&
      finding.rule === rule && finding.line === 1), rule + " in example-" + i);
  }
});

for (const count of [599, 600, 601]) {
  test(count + " changed lines (deletions plus additions)", (t) => {
    const repo = fixture(t);
    repo.write("old.txt", lines(300));
    const base = repo.commit();
    repo.drop("old.txt");
    repo.write("new.txt", "replacement\n".repeat(count - 300));
    const report = classify(repo.dir, base, repo.commit(), count > 600 ? "flagged" : "clean");
    assert.equal(report.changed_lines, count);
  });
}

for (const count of [24, 25, 26]) {
  test(count + " files (including a binary numstat row)", (t) => {
    const repo = fixture(t);
    const base = repo.commit();
    for (let i = 1; i < count; i++) repo.write("file-" + i, lines(1));
    repo.write("image.bin", Buffer.from([0, 9, 255]));
    const report = classify(repo.dir, base, repo.commit(), count > 25 ? "flagged" : "clean");
    assert.equal(report.files.length, count);
    assert.ok(report.files.includes("image.bin"));
    assert.equal(report.changed_lines, count - 1);
  });
}

test("rename out of owner and into owner paths counts once per move", (t) => {
  const repo = fixture(t);
  repo.write(".github/old.txt", lines(1));
  repo.write("policy.txt", "a different line\n");
  const base = repo.commit();
  repo.move(".github/old.txt", "old.txt");
  repo.move("policy.txt", ".github/new.txt");
  const report = classify(repo.dir, base, repo.commit(), "owner");
  assert.deepEqual(report.files, [".github/new.txt", "old.txt"]);
  assert.equal(report.changed_lines, 0);
  assert.deepEqual(report.findings.map(({ file }) => file).sort(), [".github/new.txt", ".github/old.txt"]);
});

test("odd paths retain their filename and added line number", (t) => {
  const repo = fixture(t);
  const paths = ["has space.ts", "café.ts", 'has "quotes".ts', "line\nand\ttab.ts"];
  const base = repo.commit();
  for (const file of paths) repo.write(file, "first\n++ looks like a header\nclient.fetch(url)\n");
  const report = classify(repo.dir, base, repo.commit(), "flagged");
  assert.deepEqual(report.files, [...paths].sort());
  assert.deepEqual(report.findings.sort((a, b) => a.file < b.file ? -1 : 1),
    report.files.map((file) => ({ tier: "flagged", rule: "network API", file, line: 3 })));
});

test("edited rename scans only its actual additions", (t) => {
  const repo = fixture(t);
  const shared = "client.fetch(endpoint)\n" + lines(30);
  repo.write("before.ts", shared);
  const base = repo.commit();
  repo.move("before.ts", "after.ts");
  repo.write("after.ts", shared + "std::env::var_os('EXAMPLE_KEY')\n");
  const report = classify(repo.dir, base, repo.commit(), "flagged");
  assert.deepEqual(report.files, ["after.ts"]);
  assert.equal(report.changed_lines, 1);
  assert.deepEqual(report.findings.map(({ rule }) => rule), ["secret environment read"]);
});

test("deleted and unchanged lines do not trigger content rules", (t) => {
  const repo = fixture(t);
  repo.write("gone.ts", "client.fetch(url)\n");
  repo.write("kept.ts", "unsafe { operation() }\nold\n");
  const base = repo.commit();
  repo.drop("gone.ts");
  const deletion = repo.commit();
  assert.equal(classify(repo.dir, base, deletion, "clean").changed_lines, 1);
  repo.write("kept.ts", "unsafe { operation() }\nnew\n");
  assert.deepEqual(classify(repo.dir, base, repo.commit(), "clean").findings, []);
});

test("three-dot diff ignores commits added only to the base branch", (t) => {
  const repo = fixture(t);
  const split = repo.commit();
  repo.write(".github/trunk.txt", lines(1));
  const trunk = repo.commit();
  git(repo.dir, "checkout", "-q", "--detach", split);
  assert.deepEqual(classify(repo.dir, trunk, split, "clean").files, []);
  repo.write("patch.txt", lines(1));
  assert.deepEqual(classify(repo.dir, trunk, repo.commit(), "clean").files, ["patch.txt"]);
});

test("git failure fails closed for missing objects and an invalid repository", (t) => {
  const repo = fixture(t);
  const head = repo.commit();
  for (const [cwd, base] of [[repo.dir, "f".repeat(head.length)], [tmpdir(), head]]) {
    assert.deepEqual(classify(cwd, base, head, "owner").findings,
      [{ tier: "owner", rule: "diff classification failed", file: "*" }]);
  }
});

test("head attributes cannot hide a network addition from the base copy", (t) => {
  const repo = fixture(t);
  const base = repo.commit();
  repo.write(".gitattributes", "*.ts -diff\n");
  repo.write("fixture.ts", "client.fetch(endpoint)\n");
  const report = classify(repo.dir, base, repo.commit(), "flagged");
  assert.ok(report.findings.some(({ file, rule }) => file === "fixture.ts" && rule === "network API"));
});

test("base_copy_survives_head_edit", (t) => {
  const repo = fixture(t);
  const path = ".github/agent-policy/check.ts";
  repo.write(path, readFileSync(policy));
  const base = repo.commit();
  repo.write(path, "throw new Error('the head copy must not be executed');\n");
  const head = repo.commit();
  repo.write("trusted-check.ts", git(repo.dir, "show", base + ":" + path) + "\n");
  const report = classify(repo.dir, base, head, "owner", join(repo.dir, "trusted-check.ts"));
  assert.deepEqual(report.files, [path]);
});
