#!/usr/bin/env python3
"""Measurement only (Linux). Usage: hunt.py BINARY perf|sweep-N

perf: the three scripted scenes, 5 runs each. sweep-N: every third scene, once.
Timed runs are sequential so they do not disturb each other.
"""
import json
import subprocess
import sys
import tempfile
from pathlib import Path

binary, part = sys.argv[1:]
out = Path("frames")
out.mkdir(exist_ok=True)


def run(scene, tag, extra, limit):
    log = out / f"{tag}.jsonl"
    with tempfile.TemporaryDirectory() as data:
        cmd = ["/usr/bin/env", f"RUNE_FRAME_LOG={log}", binary, "--data-dir", data]
        cmd += ["--scene", scene, "--scale", "1", *extra]
        try:
            p = subprocess.run(cmd, capture_output=True, text=True, timeout=limit)
            status = "ok" if p.returncode == 0 else f"exit {p.returncode}: {p.stderr.strip()[-160:]}"
        except subprocess.TimeoutExpired:
            status = f"timeout {limit}s"
    rows = []
    if log.exists():
        for line in log.read_text().splitlines():
            row = json.loads(line) if line.strip() else {"end": True}
            if "end" not in row:
                rows.append(row)
    return rows, status


def cpu(row):
    return float(row.get("cpu_ms", 0))


def summary(rows, tag, status):
    if not rows:
        return 0, f"{tag} | {status} | no frames"
    later = sorted(rows[1:], key=cpu) or rows
    p50, p95 = cpu(later[len(later) // 2]), cpu(later[int(len(later) * 0.95)])
    top = max(rows, key=cpu)
    return cpu(top), (
        f"{tag} | {status} | n={len(rows)} first={cpu(rows[0]):.1f} p50={p50:.2f} "
        f"p95={p95:.2f} later_max={cpu(later[-1]):.1f} | {json.dumps(top)[:420]}"
    )


results = []
if part == "perf":
    for name in ("home", "ask", "meeting"):
        script = ["--script", f"tools/perf/{name}.json", "--at", "mark:end", "--fps", "60"]
        for i in range(5):
            tag = f"perf-{name}-{i}"
            rows, status = run(f"perf-{name}", tag, script, 90)
            results.append(summary(rows, tag, status))
else:
    listing = subprocess.run(
        [binary, "--list-scenes"], capture_output=True, text=True, timeout=60, check=True
    ).stdout
    scenes = [line.split()[0] for line in listing.splitlines() if line.strip()]
    snap = ["--snap", f"{tempfile.gettempdir()}/s.png", "--size", "1280x900"]
    for scene in scenes[int(part[-1])::3]:
        rows, status = run(scene, scene.replace("/", "_"), snap, 25)
        results.append(summary(rows, scene, status))
    results.sort(key=lambda r: -r[0])

print("```")
for _, line in results:
    print(line)
print("```")
if not any("| ok |" in line for _, line in results):
    sys.exit("no scene ran successfully")
