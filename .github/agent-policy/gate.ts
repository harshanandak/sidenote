// Trusted advisory gate. Run the base copy: node gate.ts <base SHA> <head SHA>.
// Reads labels from PR_LABELS_JSON. Exits 0 only for clean or approved flagged diffs.
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join, relative, resolve } from "node:path";

type Verdict = "clean" | "flagged" | "owner";

const STRICT_LABEL = "agent-strict-review";
const POLICY_PATH = ".github/agent-policy/check.ts";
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

function git(cwd: string, args: string[]) {
  const result = spawnSync("git", args, { cwd, env: gitEnv(), maxBuffer: 16 * 1024 * 1024 });
  if (result.error) throw result.error;
  return result;
}

function requireCommit(cwd: string, sha: string, role: string) {
  if (!SHA.test(sha)) throw new Error("expected explicit " + role + " SHA");
  const result = git(cwd, ["cat-file", "-e", sha + "^{commit}"]);
  if (result.status !== 0) throw new Error("missing " + role + " commit object " + sha + "; failing closed");
}

function tempRootOutside(cwd: string) {
  const root = resolve(process.env.RUNNER_TEMP || tmpdir());
  const rel = relative(resolve(cwd), root);
  const outside = rel === ".." || rel.startsWith("../") || rel.startsWith("..\\") || isAbsolute(rel);
  if (!outside) throw new Error("trusted-copy temporary directory is inside the checkout; failing closed");
  return root;
}

function extractBaseCopy(cwd: string, base: string, directory: string) {
  const result = git(cwd, ["show", base + ":" + POLICY_PATH]);
  if (result.status !== 0 || result.stdout.length === 0) {
    const detail = result.stderr?.toString("utf8").trim();
    throw new Error("missing trusted base copy " + POLICY_PATH + " at " + base + "; failing closed" + (detail ? ": " + detail : ""));
  }
  const script = join(directory, "check.ts");
  writeFileSync(script, result.stdout, { mode: 0o600 });
  return script;
}

function labels() {
  const raw = process.env.PR_LABELS_JSON ?? "[]";
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw.trim() || "[]");
  } catch {
    throw new Error("invalid PR_LABELS_JSON; failing closed");
  }
  if (!Array.isArray(parsed) || parsed.some((label) => typeof label !== "string")) {
    throw new Error("PR_LABELS_JSON must be a JSON string array; failing closed");
  }
  return new Set(parsed);
}

function runPolicy(cwd: string, script: string, base: string, head: string) {
  const result = spawnSync(process.execPath, [script, base, head], {
    cwd, encoding: "utf8", env: gitEnv(), maxBuffer: 64 * 1024 * 1024,
  });
  if (result.error) throw result.error;
  if (![0, 1, 2].includes(result.status ?? -1)) {
    throw new Error("trusted policy exited unexpectedly with status " + (result.status ?? result.signal) + "; failing closed");
  }
  let report: { verdict?: unknown };
  try {
    report = JSON.parse(result.stdout);
  } catch {
    throw new Error("trusted policy did not print verdict JSON; failing closed");
  }
  const verdict = report.verdict;
  if (verdict !== "clean" && verdict !== "flagged" && verdict !== "owner") {
    throw new Error("trusted policy printed an unknown verdict; failing closed");
  }
  return { output: result.stdout, error: result.stderr, verdict };
}

function outcome(verdict: Verdict, names: Set<string>): [number, string] {
  if (verdict === "clean") return [0, "agent policy: clean; pass"];
  if (verdict === "owner") return [2, "agent policy: owner-tier change; human merge required"];
  if (names.has(STRICT_LABEL)) return [0, "agent policy: flagged; pass because " + STRICT_LABEL + " is present"];
  return [1, "agent policy: flagged; add the " + STRICT_LABEL + " label after strict review to pass"];
}

let temporary = "";
try {
  const [, , base = "", head = ""] = process.argv;
  const cwd = process.cwd();
  requireCommit(cwd, base, "base");
  requireCommit(cwd, head, "head");
  temporary = mkdtempSync(join(tempRootOutside(cwd), "agent-policy-"));
  const policy = runPolicy(cwd, extractBaseCopy(cwd, base, temporary), base, head);
  if (policy.output) process.stdout.write(policy.output.endsWith("\n") ? policy.output : policy.output + "\n");
  if (policy.error) process.stderr.write(policy.error.endsWith("\n") ? policy.error : policy.error + "\n");
  const [code, message] = outcome(policy.verdict, labels());
  if (code === 0) console.log(message); else console.error(message);
  process.exitCode = code;
} catch (error) {
  console.error("agent policy gate failed closed: " + (error instanceof Error ? error.message : String(error)));
  process.exitCode = 2;
} finally {
  if (temporary) rmSync(temporary, { recursive: true, force: true });
}
