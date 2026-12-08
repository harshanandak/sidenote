"""Measure process creation to the startup probe's first useful frame."""
import argparse, hashlib, json, math, os, subprocess, sys, tempfile, time, unittest
from pathlib import Path
TASK = "Synthetic launch proof"
EXPECTED = [["home-needs-you", TASK]]
ROOTS = "appdata localappdata home tmp data hex/meetings peers bin receipts localappdata/Sidenote/updates".split()
REQUIRED = "rust_entry fixture_copied locks_acquired constructor_complete setup_complete native_created view_built encoded text_complete shown drawn useful".split()
REPORTED = "rust_entry fixture_copied locks_acquired constructor_complete setup_complete native_created view_built encoded submitted shown drawn useful".split()
BUDGET_MS = 300.0
def percentile(values, percent):
    ordered = sorted(values)
    if not ordered: raise ValueError("percentile needs values")
    return ordered[max(0, math.ceil(len(ordered) * percent / 100.0) - 1)]
def distribution(values):
    return {"min": min(values), "p50": percentile(values, 50), "p95": percentile(values, 95), "max": max(values)}
def summarize(rows):
    failures = {}
    for row in rows:
        if not row["ok"]: failures[row["error"]] = failures.get(row["error"], 0) + 1
    ok = [row for row in rows if row["ok"]]
    out = {"runs": len(rows), "ok_runs": len(ok), "failed_runs": len(rows) - len(ok),
        "failures": dict(sorted(failures.items())), "budget_ms": BUDGET_MS, "within_budget": bool(ok)}
    if not ok: return out
    out["useful_ms"] = distribution([row["useful_ms"] for row in ok])
    out["stages_ms"] = {stage: distribution(values) for stage in REPORTED
        if (values := [row.get("stages", {}).get(stage) for row in ok if stage in row.get("stages", {})])}
    out["within_budget"] = out["useful_ms"]["p95"] <= BUDGET_MS
    return out
def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True); path.write_text(json.dumps(value, separators=(",", ":")), encoding="utf-8")
def make_fixture(root):
    for relative in ROOTS: (root / relative).mkdir(parents=True, exist_ok=True)
    meeting = root / "hex/meetings/1700000000000-1"
    write_json(meeting / "manifest.json", {"created_at_ms": 1700000000000})
    write_json(meeting / "english-summary.json", {"schema": 1, "title": "Synthetic launch fixture", "context": [], "topics": [], "to_settle": [],
        "todo": [{"id": "synthetic-task", "task": TASK, "title": TASK, "status": "todo"}]})
    write_json(meeting / "tasks.json", {"tasks": [{"i": 0, "mine": True}]})
def fixture_hash(root):
    digest = hashlib.sha256()
    for path in sorted(p for p in root.rglob("*") if p.is_file()):
        relative = path.relative_to(root)
        if relative.parts[0] != "receipts": digest.update(str(relative).encode() + b"\0" + path.read_bytes() + b"\0")
    return digest.hexdigest()
def content_token(expect_json):
    return int.from_bytes(hashlib.sha256(expect_json.encode()).digest()[:8], "little")
def probe_environment(root, expect_json):
    env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "NUMBER_OF_PROCESSORS") if name in os.environ}
    env["SIDENOTE_STARTUP_PROBE_ROOT"] = str(root); env["SIDENOTE_STARTUP_PROBE_EXPECT"] = expect_json
    return env
def creation_time_ns(process, fallback_ns):
    if sys.platform != "win32": return fallback_ns
    import ctypes; from ctypes import wintypes
    times = [wintypes.FILETIME() for _ in range(4)]
    args = [ctypes.byref(value) for value in times]
    if not ctypes.windll.kernel32.GetProcessTimes(wintypes.HANDLE(process._handle), *args): raise OSError("GetProcessTimes failed")
    return (((times[0].dwHighDateTime << 32) | times[0].dwLowDateTime) - 116444736000000000) * 100
def receipt_error(receipt, expect_json):
    if not isinstance(receipt, dict): return "receipt_shape"
    if receipt.get("schema") != 2 or receipt.get("clock") != "rust_entry_monotonic_us": return "receipt_schema"
    if receipt.get("content_token") != content_token(expect_json): return "content_token"
    if not isinstance(receipt.get("rust_entry_unix_us"), int): return "rust_entry_clock"
    if receipt.get("expected_elements") != len(EXPECTED) or receipt.get("matched_elements") != len(EXPECTED): return "useful_content"
    out = {}
    try:
        for name, at in receipt.get("marks_us", []):
            if not isinstance(name, str) or not isinstance(at, int) or at < 0 or at == 2**128 - 1: return "mark_value"
            if name in out: return "duplicate_stage"
            out[name] = at
    except (TypeError, ValueError):
        return "marks_shape"
    for stage in REQUIRED:
        if stage not in out: return f"missing_stage:{stage}"
    if "copied" not in out and "presented" not in out: return "missing_stage:submitted"
    return out
def run_once(executable, root, timeout):
    make_fixture(root)
    expect_json = json.dumps(EXPECTED, separators=(",", ":"))
    before_hash = fixture_hash(root)
    started_ns = time.time_ns()
    try: process = subprocess.Popen([str(executable)], env=probe_environment(root, expect_json),
        stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    except OSError: return {"ok": False, "error": "launch_failed"}
    try:
        created_ns = creation_time_ns(process, started_ns)
        process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        process.kill(); process.communicate()
        return {"ok": False, "error": "timeout"}
    except OSError:
        process.kill(); process.communicate()
        return {"ok": False, "error": "process_clock"}
    if process.returncode != 0: return {"ok": False, "error": f"exit_status:{process.returncode}"}
    if fixture_hash(root) != before_hash: return {"ok": False, "error": "changed_fixture_hash"}
    receipt_path = root / "receipts/launch.json"
    if not receipt_path.is_file(): return {"ok": False, "error": "missing_receipt"}
    try: receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError): return {"ok": False, "error": "receipt_shape"}
    marks = receipt_error(receipt, expect_json)
    if isinstance(marks, str): return {"ok": False, "error": marks}
    rust_ns = receipt["rust_entry_unix_us"] * 1000
    project = lambda stage: (rust_ns + stage * 1000 - created_ns) / 1_000_000.0
    stages = {stage: project(at) for stage in REPORTED if stage in marks for at in [marks[stage]]}
    stages["submitted"] = project(marks.get("copied", marks.get("presented")))
    if not all(math.isfinite(value) and value >= 0.0 for value in [project(0), *stages.values()]): return {"ok": False, "error": "clock_order"}
    return {"ok": True, "useful_ms": stages["useful"], "launcher_ms": project(0), "stages": stages}
def cohort(executable, runs, timeout):
    with tempfile.TemporaryDirectory(prefix="sidenote-startup-projection-") as workspace:
        rows = []
        for index in range(runs):
            root = Path(workspace) / f"sidenote-startup-run-{index}"
            root.mkdir(); rows.append(run_once(executable, root, timeout))
    return rows
class StartupProjectionTests(unittest.TestCase):
    def self_test_percentile_and_failed_runs(self):
        self.assertEqual(percentile([40.0, 10.0, 30.0, 20.0], 50), 20.0); self.assertEqual(percentile([40.0, 10.0, 30.0, 20.0], 95), 40.0)
        rows = [{"ok": True, "useful_ms": 100.0}, {"ok": True, "useful_ms": 200.0},
            {"ok": False, "error": "timeout"}, {"ok": False, "error": "missing_stage:useful"}]
        summary = summarize(rows)
        self.assertEqual(summary["runs"], 4); self.assertEqual(summary["ok_runs"], 2)
        self.assertEqual(summary["failed_runs"], 2); self.assertEqual(summary["failures"], {"missing_stage:useful": 1, "timeout": 1})
        self.assertEqual(summary["useful_ms"]["p50"], 100.0)
        self.assertEqual(summary["useful_ms"]["p95"], 200.0)
def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--runs", type=int, default=20); parser.add_argument("--timeout", type=float, default=15.0)
    args = parser.parse_args()
    if os.environ.get("CI") != "true": parser.error("runs only on hosted CI (CI=true): each run opens a real app window")
    if args.runs < 1 or args.timeout <= 0.0: parser.error("--runs must be positive and --timeout must be above zero")
    summary = summarize(cohort(args.executable, args.runs, args.timeout))
    sys.stdout.write(json.dumps(summary, indent=2, sort_keys=True) + "\n"); return 0 if summary["ok_runs"] == summary["runs"] and summary["within_budget"] else 1
if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        StartupProjectionTests().self_test_percentile_and_failed_runs()
        print("self-test ok")
    else:
        raise SystemExit(main())
