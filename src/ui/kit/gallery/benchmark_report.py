"""Report-only benchmark drift check for the kit gallery.

Compares the geometry tokens in ``src/ui/kit/tokens.rs`` with the values in
the approved HTML benchmark (``.seg``, ``.k-seg``, ``.k-tab``, ``.menu``,
``.mi``, ``.k-sheet``, ``.notice``, ``.toast``, ``.chip``, ``.av``,
``.k-search``, ``.pill``, ``.rpill``, ``.sw2``), and, when frozen benchmark
crops exist under ``benchmark-crops/``, reports the mean per-channel pixel
difference between each crop and the matching gallery golden.

This never blocks CI: it exits 0 unless ``--strict`` is passed and drift is
found. Per the kit blueprint it stays report-only until every primitive
converges, then a later phase makes the geometry check blocking.

Run from the repository root:

    python -I src/ui/kit/gallery/benchmark_report.py
    python -I src/ui/kit/gallery/benchmark_report.py --strict
"""
import argparse
import importlib.util
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
GALLERY = Path(__file__).resolve().parent
TOKENS = GALLERY.parent / "tokens.rs"
GOLDENS = GALLERY / "goldens"
CROPS = GALLERY / "benchmark-crops"
PNG_TOOLS = ROOT / "tools/frame_contracts.py"

# Benchmark geometry per primitive: (token group, token name, expected value).
EXPECTED = {
    "Space": [
        ("X1", 1.0), ("X2", 2.0), ("X5", 5.0), ("X6", 6.0), ("X7", 7.0),
        ("X8", 8.0), ("X9", 9.0), ("X10", 10.0), ("X11", 11.0),
        ("X12", 12.0), ("X14", 14.0), ("X16", 16.0), ("X18", 18.0),
    ],
    "Radius": [
        ("ROW", 8.0), ("TAB", 8.0), ("MENU_ITEM", 8.0), ("SEGMENT_COMPACT", 8.0),
        ("SEGMENTED", 9.0), ("SWITCH", 10.0), ("CARD", 12.0), ("MENU", 12.0),
        ("TOAST", 12.0), ("CHIP", 13.0), ("BUTTON", 14.0), ("NOTICE", 14.0),
        ("LIVE_PILL", 16.0), ("ICON_BUTTON", 16.0), ("SHEET", 18.0),
        ("ASK", 24.0), ("SEGMENT_ITEM", 7.0), ("SEGMENT_COMPACT_ITEM", 6.0),
    ],
    "Size": [
        ("CONTROL", 28.0), ("NAV", 30.0), ("CHIP", 26.0),
        ("SEGMENT_COMPACT", 26.0), ("LIVE_PILL", 32.0), ("ASK", 48.0),
        ("SWITCH_W", 34.0), ("SWITCH_H", 20.0), ("SWITCH_KNOB", 16.0),
        ("AVATAR", 20.0), ("SEARCH_W", 230.0), ("DIALOG_W", 340.0),
        ("PAGE_MAX", 1040.0), ("PAGE_GUTTER", 32.0), ("SIDEBAR", 204.0),
    ],
    "Elevation": [
        ("RING_SPREAD", 1.0), ("CARD_Y", 1.0), ("CARD_BLUR", 2.0),
        ("FLOAT_Y", 8.0), ("FLOAT_BLUR", 24.0),
        ("FLOAT_UP_Y", -6.0), ("FLOAT_UP_BLUR", 28.0),
    ],
}

TOKEN_RE = re.compile(r"pub const (\w+): f32 = (-?[\d.]+);")


def load_module(path, name):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def parse_tokens(path=TOKENS):
    text = path.read_text(encoding="utf-8")
    groups = {}
    current = None
    for line in text.splitlines():
        header = re.match(r"pub struct (\w+);", line)
        if header:
            current = header.group(1)
            groups.setdefault(current, {})
            continue
        match = TOKEN_RE.search(line)
        if match and current is not None:
            groups[current][match.group(1)] = float(match.group(2))
    return groups


def geometry_rows(tokens):
    rows = []
    drift = 0
    for group, expected in EXPECTED.items():
        found = tokens.get(group, {})
        for name, want in expected:
            got = found.get(name)
            if got == want:
                rows.append(f"ok    {group}::{name} = {want:g}")
            else:
                drift += 1
                rows.append(
                    f"DRIFT {group}::{name} = {got if got is not None else 'missing'} (benchmark {want:g})"
                )
    return rows, drift


def png_mean_diff(a_path, b_path, tools):
    def size_and_rows(path):
        data = path.read_bytes()
        import struct

        if len(data) < 33 or data[:8] != b"\x89PNG\r\n\x1a\n":
            raise ValueError(f"{path}: invalid PNG signature")
        width, height = struct.unpack_from(">II", data, 16)
        return (width, height), tools.png_pixels(path, (width, height))

    size_a, rows_a = size_and_rows(a_path)
    size_b, rows_b = size_and_rows(b_path)
    if size_a != size_b:
        return None, f"size differs: golden {size_a} vs crop {size_b}"
    total = 0
    count = 0
    for row_a, row_b in zip(rows_a, rows_b):
        for i in range(0, len(row_a), 4):
            for channel in range(3):
                total += abs(row_a[i + channel] - row_b[i + channel])
                count += 1
    return (total / count if count else 0.0), ""


def crop_rows(goldens_dir, crops_dir):
    rows = []
    compared = 0
    if not crops_dir.is_dir():
        rows.append(f"crops: none frozen at {crops_dir} (geometry-only report)")
        return rows, compared
    tools = load_module(PNG_TOOLS, "sidenote_frame_contracts")
    for crop in sorted(crops_dir.glob("*.png")):
        golden = goldens_dir / crop.name
        if not golden.is_file():
            rows.append(f"skip  {crop.name}: no matching golden")
            continue
        diff, note = png_mean_diff(golden, crop, tools)
        compared += 1
        if diff is None:
            rows.append(f"skip  {crop.name}: {note}")
        else:
            rows.append(f"crop  {crop.name}: mean abs diff {diff:.2f}/255")
    return rows, compared


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--strict", action="store_true", help="exit 1 on any drift")
    parser.add_argument("--tokens", type=Path, default=TOKENS)
    parser.add_argument("--goldens-dir", type=Path, default=GOLDENS)
    parser.add_argument("--crops-dir", type=Path, default=CROPS)
    args = parser.parse_args()

    tokens = parse_tokens(args.tokens)

    rows, drift = geometry_rows(tokens)
    rows.append(f"geometry: {len(rows) - drift}/{len(rows)} tokens match the benchmark; {drift} drift")
    crop_lines, compared = crop_rows(args.goldens_dir, args.crops_dir)
    rows.extend(crop_lines)
    rows.append(f"benchmark report: {drift} drift, {compared} crops compared (report-only)")
    for line in rows:
        print(line)
    if args.strict and drift:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
