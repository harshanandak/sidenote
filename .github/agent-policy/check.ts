// Deterministic policy check. Run the trusted copy: node check.ts <base SHA> <head SHA>.
// Prints the Hex verdict JSON, with "owner" replacing "dax". Exits 0, 1, or 2.
import { spawnSync } from "node:child_process";

type Finding = { tier: "flagged" | "owner"; rule: string; file: string; line?: number };
type Rule = [RegExp, string];

const OWNER_PATHS: Rule[] = [
  [/^\.github\//, "CI, release or ownership config"],
  [/(^|\/)CODEOWNERS$/, "code ownership"],
  [/^tools\/(pack_release\.ps1|release_publish\.sh|release_update_proof\.ps1|pack_linux\.py|qualify_hex_artifact_signature\.ps1)$/, "release or signing tool"],
  [/^(src\/(main\.rs|updates_windows.*|hex_(install|dependency)\.rs)|assets\/hex-dependency\.json)$/, "updater trust"],
  [/^src\/(core\/(annotations\/(media|note)\.rs|meeting_router\/hex\.rs|knowledge_scope(\.rs|\/consent\.rs))|hex_(engine|probe)\.rs|mcp\/(access|network)\.rs|service\/speech\/listener\.rs)$/, "redaction or access boundary"],
  [/^(relay\/src\/index\.ts|crates\/sidenote-sync\/src\/(identity|linux_secret)\.rs|SECURITY\.md)$/, "redaction or access boundary"],
];

const FLAGGED_PATHS: Rule[] = [
  [/(^|\/)(Cargo\.toml|Cargo\.lock)$|(^|\/)\.cargo\//, "Cargo dependencies or config"],
  [/(^|\/)(package\.json|bun\.lockb?|package-lock\.json)$/, "JavaScript dependencies"],
  [/(^|\/)build\.rs$/, "build script"],
  [/^packaging\//, "packaging"],
  [/(^|\/)(?:(?:AGENTS|CLAUDE)\.md$|opencode\.jsonc?$|\.opencode\/)/, "agent instructions or config"],
  [/^(crates\/sidenote-sync\/src\/(store|wire)\.rs|src\/core\/(sync_state\.rs|notes\/schema\.rs))$/, "storage or sync schema"],
  [/^relay\/(migrations\/|(?:harness\/)?wrangler\.toml$)/, "relay schema or migration config"],
];

const LINE_RULES: Rule[] = [
  [/\b(?:https?|wss?):\/\//i, "new URL"],
  [/["'`][^"'`\s]*\b[a-z0-9-]+\.(com|net|org|io|dev|ai|ly|xyz|app|co|sh|me|cloud|rs|gg|so|to|tk|ru|cn)\b[^"'`]*["'`]/i, "new host string"],
  [/\b(?:Command::new|std::process|process::Command|child_process|Deno\.Command|osascript|NSTask|subprocess|Popen|os\.(?:system|popen|exec\w*|spawn\w*))\b|\b(?:Bun\.spawn|ShellExecute|CreateProcess|posix_spawn|execv)|["'`](\/bin\/)?(ba|z)?sh["'`]\s*,\s*["'`]-c|\b(?:spawn(?:Sync)?|exec(?:File)?(?:Sync)?)\s*\(/, "process spawning"],
  [/\b(?:reqwest|ureq|hyper|TcpStream|TcpListener|UdpSocket|tokio::net|std::net|curl|wget|WebSocket|URLSession|XMLHttpRequest|node:(?:net|tls|https?))\b|\b(?:NSURL|WinHttp)|\b(?:fetch|https?\.(?:get|request))\s*\(/, "network API"],
  [/\bunsafe\b/, "unsafe code"],
  [/[A-Za-z0-9+/]{100,}={0,2}|\b[0-9a-fA-F]{64,}\b|(\\x[0-9a-fA-F]{2}){16,}|(0x[0-9a-fA-F]{2}\s*,\s*){32,}/, "encoded blob"],
  [/[\u200B-\u200F\u202A-\u202E\u2060-\u2064\u2066-\u2069\uFEFF\u00AD]/, "bidi or zero-width character"],
  [/\b(?:env::var(?:_os)?|getenv|process\.env|Deno\.env\.get|Bun\.env)\b.*(?:TOKEN|SECRET|KEY|PASSWORD|CREDENTIAL)/i, "secret environment read"],
];

const MAX_CHANGED_LINES = 600;
const MAX_FILES = 25;
const SHA = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i;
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

function gitEnv() {
  const env: Record<string, string | undefined> = { ...process.env };
  for (const key of Object.keys(env)) {
    if (GIT_REPOSITORY_ENV.has(key.toUpperCase())) delete env[key];
  }
  return env;
}

function diff(base: string, head: string, ...format: string[]) {
  const result = spawnSync("git", [
    "--no-replace-objects", "-c", "core.quotePath=true", "diff", "--no-color", "--no-ext-diff",
    "--no-textconv", "--no-relative", "--ignore-submodules=none", "--submodule=short",
    "--find-renames=50%", "-l0", "--diff-algorithm=myers", "--no-indent-heuristic",
    ...format, base + "..." + head, "--",
  ], { encoding: "buffer", maxBuffer: 64 * 1024 * 1024, env: { ...gitEnv(), GIT_ATTR_SOURCE: base } });
  if (result.error || result.status !== 0) throw new Error("git diff failed");
  return result.stdout;
}

function* changes(output: Buffer, metadata: (file: string, rule: string) => void) {
  const fields = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(output).split("\0");
  if (fields.pop() !== "") throw new Error("truncated git numstat");
  let i = 0;
  // --raw reports file modes even when the patch has no hunks. Both formats use literal NUL-delimited paths.
  for (; fields[i]?.startsWith(":"); i++) {
    const [, oldMode, newMode, status] = /^:(\d{6}) (\d{6}) [0-9a-f]+ [0-9a-f]+ ([A-Z])\d*$/.exec(fields[i]) ?? [];
    const from = fields[++i], to = /^[CR]$/.test(status) ? fields[++i] : from;
    if (!status || !from || !to) throw new Error("invalid git raw row");
    if (oldMode === "120000" || newMode === "120000") metadata(to, "symlink");
    if (oldMode === "160000" || newMode === "160000") metadata(to, "submodule");
    if (oldMode !== newMode && newMode === "100755") metadata(to, "executable file");
  }
  for (; i < fields.length; i++) {
    const row = /^(\d+|-)\t(\d+|-)\t([\s\S]*)$/.exec(fields[i]);
    if (!row) throw new Error("invalid git numstat row");
    // A rename leaves the row's path empty, followed by two NUL-delimited paths.
    const from = row[3] || fields[++i];
    const to = row[3] || fields[++i];
    if (!from || !to) throw new Error("missing git numstat path");
    if (row[1] === "-") metadata(to, "binary file");
    yield { from, to, changed: (Number(row[1]) || 0) + (Number(row[2]) || 0) };
  }
}

function patchPath(header: string) {
  const path = header.replace(/\t$/, "");
  if (path.startsWith("b/")) return path.slice(2);
  if (!path.startsWith('"b/') || !path.endsWith('"')) throw new Error("invalid git patch path");
  // Git C-quotes special bytes, using octal for each non-ASCII byte.
  const escapes: Record<string, string> = { a: "\x07", b: "\b", t: "\t", n: "\n", v: "\v", f: "\f", r: "\r", '"': '"', "\\": "\\" };
  const bytes = path.slice(3, -1).replace(/\\([0-7]{3}|[abtnvfr"\\])/g, (_, escape: string) =>
    escapes[escape] ?? String.fromCharCode(parseInt(escape, 8)),
  );
  return Buffer.from(bytes, "latin1").toString("utf8");
}

function check(base: string, head: string) {
  if (!SHA.test(base) || !SHA.test(head)) throw new Error("expected explicit base and head SHAs");
  const findings: Finding[] = [];
  const keys = new Set<string>();
  const add = (finding: Finding) => {
    const key = JSON.stringify([finding.rule, finding.file]);
    if (!keys.has(key)) findings.push(finding);
    keys.add(key);
  };
  const classify = (file: string) => {
    for (const [pattern, rule] of OWNER_PATHS) if (pattern.test(file)) add({ tier: "owner", rule, file });
    for (const [pattern, rule] of FLAGGED_PATHS) if (pattern.test(file)) add({ tier: "flagged", rule, file });
  };

  const files: string[] = [];
  let changed = 0;
  for (const row of changes(diff(base, head, "--raw", "--numstat", "-z"), (file, rule) => add({ tier: "flagged", file, rule }))) {
    files.push(row.to);
    changed += row.changed;
    classify(row.from);
    if (row.to !== row.from) classify(row.to);
  }
  const paths = new Set(files);
  let file = "";
  let line: number | undefined;
  for (const raw of diff(base, head, "--patch", "--unified=0", "--inter-hunk-context=0", "--src-prefix=a/", "--dst-prefix=b/").toString("utf8").split("\n")) {
    if (raw.startsWith("diff --git ")) {
      file = "";
      line = undefined;
    } else if (line === undefined && raw.startsWith("+++ ") && raw !== "+++ /dev/null") {
      file = patchPath(raw.slice(4));
      if (!paths.has(file)) throw new Error("git diff path mismatch");
    } else if (raw.startsWith("@@ ")) {
      const hunk = /^@@ -\d+(?:,\d+)? \+(\d+)/.exec(raw);
      if (!hunk) throw new Error("invalid git patch hunk");
      line = Number(hunk[1]);
    } else if (line !== undefined && raw.startsWith("+")) {
      if (!file) throw new Error("missing git patch path");
      const content = raw.slice(1);
      for (const [pattern, rule] of LINE_RULES) {
        if (pattern.test(content)) add({ tier: "flagged", rule, file, line });
      }
      line++;
    }
  }

  if (changed > MAX_CHANGED_LINES) add({ tier: "flagged", rule: "size: " + changed + " changed lines > " + MAX_CHANGED_LINES, file: "*" });
  if (files.length > MAX_FILES) add({ tier: "flagged", rule: "size: " + files.length + " files > " + MAX_FILES, file: "*" });
  const verdict = findings.some((finding) => finding.tier === "owner") ? "owner" : findings.length ? "flagged" : "clean";
  return { verdict, changed_lines: changed, files: files.sort(), findings };
}

try {
  const [, , base = "", head = ""] = process.argv;
  const result = check(base, head);
  console.log(JSON.stringify(result, null, 2));
  process.exitCode = result.verdict === "clean" ? 0 : result.verdict === "flagged" ? 1 : 2;
} catch (error) {
  console.error(error instanceof Error ? error.message : "diff classification failed");
  console.log(JSON.stringify({
    verdict: "owner", changed_lines: 0, files: [],
    findings: [{ tier: "owner", rule: "diff classification failed", file: "*" }],
  }, null, 2));
  process.exitCode = 2;
}
