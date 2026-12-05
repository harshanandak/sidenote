import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";

const policy = fileURLToPath(new URL("./check.ts", import.meta.url));
const gate = fileURLToPath(new URL("./gate.ts", import.meta.url));
const GIT_REPOSITORY_ENV = new Set([
  "GIT_DIR",
  "GIT_WORK_TREE",
  "GIT_INDEX_FILE",
  "GIT_OBJECT_DIRECTORY",
  "GIT_ALTERNATE_OBJECT_DIRECTORIES",
  "GIT_COMMON_DIR",
  "GIT_NAMESPACE",
  "GIT_CEILING_DIRECTORIES",
  "GIT_DISCOVERY_ACROSS_FILESYSTEM",
]);

function gitEnv(env = process.env) {
  const clean = { ...env };
  for (const key of Object.keys(clean)) {
    if (GIT_REPOSITORY_ENV.has(key.toUpperCase())) delete clean[key];
  }
  return clean;
}

const git = (cwd, ...args) => {
  const options = typeof args[args.length - 1] === "object" ? args.pop() : {};
  return execFileSync("git", args, {
    cwd, encoding: "utf8", env: gitEnv({ ...process.env, ...(options.env ?? {}) }),
  }).trim();
};
const lines = (count) => "ordinary line\n".repeat(count);

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), "sidenote-policy-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  git(dir, "init", "-q", "--object-format=sha1");
  git(dir, "config", "user.name", "Policy Tests"); git(dir, "config", "user.email", "policy@example.invalid");
  const write = (file, value) => { mkdirSync(dirname(join(dir, file)), { recursive: true }); writeFileSync(join(dir, file), value); };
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

function classify(cwd, base, head, verdict, script = policy, env = {}) {
  const result = spawnSync(process.execPath, [script, base, head], {
    cwd, encoding: "utf8", env: { ...gitEnv(), ...env },
  });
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
  "src/hex_dependency.rs", "src/core/knowledge_scope.rs", "src/core/knowledge_scope/consent.rs", "crates/sidenote-sync/src/linux_secret.rs",
];
const flaggedPaths = [
  "crates/sidenote-sync/src/store.rs", "crates/sidenote-sync/src/wire.rs",
  "relay/migrations/0001-init.sql", "relay/wrangler.toml", "relay/harness/wrangler.toml",
  "src/core/sync_state.rs", "src/core/notes/schema.rs", "Cargo.toml", "Cargo.lock",
  ".cargo/config.toml", "crates/sidenote-sync/.cargo/config.toml", "build.rs",
  ".cargo/profiles/custom.toml", "relay/package.json", "relay/bun.lock", "bun.lockb", "relay/package-lock.json",
  "crates/sidenote-sync/vendor/spake2/Cargo.toml", "crates/sidenote-sync/vendor/spake2/Cargo.lock",
];

for (const [path, rule] of [
  ["packaging/systemd/sidenote.service", "packaging"],
  ["AGENTS.md", "agent instructions or config"],
  ["docs/AGENTS.md", "agent instructions or config"],
  ["CLAUDE.md", "agent instructions or config"],
  [".opencode/x.json", "agent instructions or config"],
  ["opencode.json", "agent instructions or config"],
  ["opencode.jsonc", "agent instructions or config"],
]) {
  test(`${path} is flagged as ${rule}`, (t) => {
    const repo = fixture(t);
    repo.write(path, lines(1));
    const base = repo.commit();
    repo.write(path, lines(2));
    const report = classify(repo.dir, base, repo.commit(), "flagged");
    assert.deepEqual(report.findings, [{ tier: "flagged", rule, file: path }]);
  });
}

const linesByRule = [
  ["Command::new(program)", "process spawning"],
  ["spawnSync(program)", "process spawning"],
  ["unsafe { operation() }", "unsafe code"],
  ['std::env::var_os("EXAMPLE_TOKEN")', "secret environment read"],
  ["process.env.EXAMPLE_PASSWORD", "secret environment read"],
  ["client.fetch(endpoint)", "network API"],
  ["std::net::TcpStream::connect(addr)", "network API"],
  ['const url = "https://example.invalid";', "new URL"],
  ['const host = "api.example.com";', "new host string"],
  ["osascript", "process spawning"], ["NSTask", "process spawning"], ['"/bin/zsh", "-c"', "process spawning"],
  ["ShellExecuteW", "process spawning"], ["CreateProcessW", "process spawning"],
  ["posix_spawnp", "process spawning"], ["execve", "process spawning"], ["Bun.spawnSync", "process spawning"], ["subprocess.run([program])", "process spawning"], ["Popen(args)", "process spawning"], ["os.system(command)", "process spawning"], ["os.execvp(program, args)", "process spawning"],
  ["URLSession", "network API"], ["NSURLRequest", "network API"], ["WinHttpOpen", "network API"],
  ["Ab+/".repeat(25), "encoded blob"], ["af".repeat(32), "encoded blob"],
  ["\\xff".repeat(16), "encoded blob"], ["0xff, ".repeat(32), "encoded blob"],
  ["left\u202Eright", "bidi or zero-width character"], ["zero\u200Bwidth", "bidi or zero-width character"],
];

for (const [tier, paths] of [
  ["clean", ["README.md", "src/main_test.rs", "src/core/annotations/notebook.rs", "relay/src/index.test.ts"]],
  ["flagged", flaggedPaths],
  // Stay under the 25-file threshold so the size rule does not add a finding.
  ["owner", ownerPaths.slice(0, 14)],
  ["owner", ownerPaths.slice(14)],
]) {
  test(`${tier} paths from ${paths[0]}`, (t) => {
    const repo = fixture(t);
    const base = repo.commit();
    for (const path of paths) repo.write(path, lines(1));
    const report = classify(repo.dir, base, repo.commit(), tier);
    assert.deepEqual(report.files, [...paths].sort());
    assert.deepEqual(report.findings.map(({ file }) => file).sort(), tier === "clean" ? [] : report.files);
  });
}

test("added-line signals flag ordinary paths and owner takes precedence", (t) => {
  const repo = fixture(t);
  const base = repo.commit();
  for (const [i, [line]] of linesByRule.entries()) repo.write("example-" + i + ".ts", line + "\n");
  const report = classify(repo.dir, base, repo.commit(), "flagged");
  repo.write("SECURITY.md", lines(1));
  repo.write("Cargo.toml", lines(1));
  const owner = classify(repo.dir, base, repo.commit(), "owner");
  assert.ok(owner.findings.some(({ tier, file }) => tier === "flagged" && file === "Cargo.toml"));
  for (const [i, [, rule]] of linesByRule.entries()) {
    assert.ok(report.findings.some((finding) => finding.tier === "flagged" && finding.file === "example-" + i + ".ts" &&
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
  test(count + " text files", (t) => {
    const repo = fixture(t);
    const base = repo.commit();
    for (let i = 0; i < count; i++) repo.write("file-" + i, lines(1));
    const report = classify(repo.dir, base, repo.commit(), count > 25 ? "flagged" : "clean");
    assert.equal(report.files.length, count);
    assert.equal(report.changed_lines, count);
  });
}

test("retargeting an existing symlink flags it", (t) => {
  const repo = fixture(t), link = join(repo.dir, "link.txt");
  symlinkSync("safe.txt", link); const base = repo.commit(); repo.drop("link.txt"); symlinkSync("../../outside.txt", link);
  assert.deepEqual(classify(repo.dir, base, repo.commit(), "flagged").findings, [{ tier: "flagged", rule: "symlink", file: "link.txt" }]);
});
for (const [rule, changed, edit] of [
  ["binary file", 0, (repo, file) => repo.write(file, Buffer.from([0, 9, 255]))],
  ["symlink", 2, (repo, file) => { repo.drop(file); symlinkSync("target.txt", join(repo.dir, file)); }],
  ["executable file", 0, (repo, file) => chmodSync(join(repo.dir, file), 0o755)],
  ["submodule", 2, (repo, file) => { repo.drop(file); mkdirSync(join(repo.dir, file)); git(repo.dir, "update-index", "--cacheinfo", "160000," + git(repo.dir, "rev-parse", "HEAD") + "," + file); }],
]) {
  test(rule + " flags an otherwise small diff", (t) => {
    const repo = fixture(t);
    const file = "meta café.txt";
    repo.write(file, lines(1));
    const base = repo.commit();
    edit(repo, file);
    const report = classify(repo.dir, base, repo.commit(), "flagged");
    assert.deepEqual(report.findings, [{ tier: "flagged", rule, file }]);
    assert.equal(report.changed_lines, changed);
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

test("repository-location environment cannot redirect the classifier or fixture git", (t) => {
  const repo = fixture(t);
  const decoy = fixture(t);
  const base = repo.commit();
  const decoyHead = decoy.commit();
  const env = { GIT_DIR: join(decoy.dir, ".git"), GIT_WORK_TREE: decoy.dir };
  repo.write("README.md", "ordinary change\n");
  git(repo.dir, "add", "-A", { env });
  git(repo.dir, "commit", "-qm", "fixture", { env });
  const head = git(repo.dir, "rev-parse", "HEAD", { env });
  const report = classify(repo.dir, base, head, "clean", policy, env);
  assert.deepEqual(report.files, ["README.md"]);
  assert.equal(git(decoy.dir, "rev-parse", "HEAD"), decoyHead);
  assert.equal(git(decoy.dir, "status", "--porcelain"), "");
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

function runGate(cwd, base, head, names = [], env = {}) {
  const result = spawnSync(process.execPath, [gate, base, head], {
    cwd, encoding: "utf8", env: { ...gitEnv(), PR_LABELS_JSON: JSON.stringify(names), ...env },
  });
  assert.ifError(result.error);
  return result;
}

function gateFixture(t) {
  const repo = fixture(t);
  repo.write(".github/agent-policy/check.ts", readFileSync(policy));
  return { repo, base: repo.commit() };
}

test("gate clean passes without review label", (t) => {
  const { repo, base } = gateFixture(t);
  repo.write("README.md", lines(1));
  const result = runGate(repo.dir, base, repo.commit());
  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.match(result.stdout, /"verdict": "clean"/);
  assert.match(result.stdout, /agent policy: clean; pass/);
});

test("gate flagged fails without agent-strict-review and names the label", (t) => {
  const { repo, base } = gateFixture(t);
  repo.write("Cargo.toml", lines(1));
  const result = runGate(repo.dir, base, repo.commit());
  assert.equal(result.status, 1, result.stderr + result.stdout);
  assert.match(result.stdout, /"verdict": "flagged"/);
  assert.match(result.stderr, /agent-strict-review/);
});

test("gate flagged passes with agent-strict-review", (t) => {
  const { repo, base } = gateFixture(t);
  repo.write("Cargo.toml", lines(1));
  const result = runGate(repo.dir, base, repo.commit(), ["agent-strict-review"]);
  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.match(result.stdout, /"verdict": "flagged"/);
  assert.match(result.stdout, /pass because agent-strict-review is present/);
});

test("gate owner fails even with agent-strict-review", (t) => {
  const { repo, base } = gateFixture(t);
  repo.write("SECURITY.md", lines(1));
  const result = runGate(repo.dir, base, repo.commit(), ["agent-strict-review"]);
  assert.equal(result.status, 2, result.stderr + result.stdout);
  assert.match(result.stdout, /"verdict": "owner"/);
  assert.match(result.stderr, /human merge required/);
});

test("gate base_copy_survives_head_edit", (t) => {
  const { repo, base } = gateFixture(t);
  const path = ".github/agent-policy/check.ts";
  repo.write(path, "console.log(JSON.stringify({ verdict: \"clean\", changed_lines: 0, files: [], findings: [] }));\n");
  const result = runGate(repo.dir, base, repo.commit());
  assert.equal(result.status, 2, result.stderr + result.stdout);
  const report = JSON.parse(result.stdout);
  assert.equal(report.verdict, "owner");
  assert.deepEqual(report.files, [path]);
});

test("gate missing base copy fails closed", (t) => {
  const repo = fixture(t);
  const base = repo.commit();
  repo.write("README.md", lines(1));
  const result = runGate(repo.dir, base, repo.commit());
  assert.equal(result.status, 2, result.stderr + result.stdout);
  assert.match(result.stderr, /missing trusted base copy \.github\/agent-policy\/check\.ts/);
  assert.match(result.stderr, /failing closed/);
});

test("gate missing commit objects fail closed", (t) => {
  const { repo, base } = gateFixture(t);
  const missing = "f".repeat(base.length);
  for (const [baseSha, headSha, role] of [[missing, base, "base"], [base, missing, "head"]]) {
    const result = runGate(repo.dir, baseSha, headSha);
    assert.equal(result.status, 2, result.stderr + result.stdout);
    assert.match(result.stderr, new RegExp("missing " + role + " commit object"));
  }
});

test("label_on_stale_head_documented_behaviour", (t) => {
  const { repo, base } = gateFixture(t);
  repo.write("Cargo.toml", lines(1));
  const labelledHead = repo.commit();
  repo.write("README.md", "later commit\n");
  const laterHead = repo.commit();
  assert.notEqual(laterHead, labelledHead);
  const result = runGate(repo.dir, base, laterHead, ["agent-strict-review"]);
  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.match(result.stdout, /"verdict": "flagged"/);
  assert.match(result.stdout, /pass because agent-strict-review is present/);
});
