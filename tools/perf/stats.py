#!/usr/bin/env python3
"""Summarise a RUNE_FRAME_LOG file: p50/p95 of cpu_ms, view_cpu, commit_cpu,
paint_cpu, excluding frame 1.

Usage: stats.py frame.jsonl [label]
"""
import json
import sys


def pct(sorted_vals, p):
    if not sorted_vals:
        return float("nan")
    k = min(len(sorted_vals) - 1, max(0, int(round(p / 100 * len(sorted_vals))) - 1))
    return sorted_vals[k]


def main() -> None:
    path = sys.argv[1]
    label = sys.argv[2] if len(sys.argv) > 2 else path
    rows = []
    with open(path) as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            obj = json.loads(line)
            if "end" in obj:
                continue
            rows.append(obj)
    rows = rows[1:]  # exclude frame 1
    print(f"{label}: n={len(rows)} frames (excl. frame 1)")
    print(f"{'field':<12} {'p50':>10} {'p95':>10} {'mean':>10} {'max':>10}")
    for field in ("cpu_ms", "view_cpu", "commit_cpu", "paint_cpu"):
        vals = sorted(float(r.get(field, 0.0)) for r in rows)
        mean = sum(vals) / len(vals) if vals else float("nan")
        print(
            f"{field:<12} {pct(vals, 50):>10.3f} {pct(vals, 95):>10.3f} "
            f"{mean:>10.3f} {(vals[-1] if vals else float('nan')):>10.3f}"
        )


if __name__ == "__main__":
    main()
