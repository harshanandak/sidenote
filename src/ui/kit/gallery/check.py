"""Render and compare the headless kit gallery goldens.

Runner OS: windows-latest, like .github/workflows/render.yml. CI runs
`python -I src/ui/kit/gallery/check.py --output artifacts/kit`, then uploads
artifacts/kit. The shared renderer executes
target/x86_64-pc-windows-gnu/debug/sidenote.exe; Linux is not supported by that
render path.
"""
import argparse
import importlib.util
from pathlib import Path
import shutil
import struct
import sys
import tempfile
import zlib

ROOT = Path(__file__).resolve().parents[4]
GALLERY = Path(__file__).resolve().parent
GOLDENS = GALLERY / "goldens"
RENDERER = ROOT / "tools/render_settings_build.py"
PNG_TOOLS = ROOT / "tools/frame_contracts.py"
WIDTH = 1320
HEIGHT = 900
SCENES = (
    "kit-button",
    "kit-card",
    "kit-list-row",
    "kit-nav-item",
    "kit-settings-row",
    "kit-empty-state",
    "kit-chip",
    "kit-segmented",
    "kit-tabs",
    "kit-menu",
    "kit-sheet",
    "kit-notice",
    "kit-toast",
    "kit-switch",
    "kit-avatar",
    "kit-search-field",
    "kit-ask-pill",
    "kit-live-pill",
)
THEMES = ("dark", "light")
EVENTS = {
    "kit-nav-item": [{"type": "move", "key": "nav-meetings", "t": 0.3}],
}


def load_module(path, name):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def fixed_review_jobs(jobs, *, exact=False):
    if exact:
        yield from jobs
        return
    for name, scene, _width, _theme, height, events in jobs:
        for theme in THEMES:
            yield (name, scene, WIDTH, theme, height, events)


def render(output, exe):
    renderer = load_module(RENDERER, "sidenote_render_settings_build")
    renderer.PAGES = []
    renderer.EXTRA_PICTURE_JOBS = [
        (scene, scene, WIDTH, "dark", HEIGHT, EVENTS.get(scene)) for scene in SCENES
    ]
    renderer.review_jobs = fixed_review_jobs
    argv = sys.argv
    command = [
        str(RENDERER),
        "--only=" + ",".join(SCENES),
        "--review-pictures",
        "--output",
        str(output),
    ]
    if exe is not None:
        command += ["--exe", str(exe)]
    sys.argv = command
    try:
        renderer.main()
    finally:
        sys.argv = argv


def rendered_png(directory, scene, theme):
    canonical = directory / f"{scene}-{theme}.png"
    if canonical.is_file():
        return canonical
    return directory / f"settings-{scene}-{WIDTH}-{theme}.png"


def copy_canonical_renders(output):
    for scene in SCENES:
        for theme in THEMES:
            raw = output / f"settings-{scene}-{WIDTH}-{theme}.png"
            if not raw.is_file():
                raise RuntimeError(f"missing render {raw}")
            shutil.copyfile(raw, output / f"{scene}-{theme}.png")


def png_info(path):
    data = path.read_bytes()
    if len(data) < 33 or data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path}: invalid PNG signature")
    length, tag = struct.unpack_from(">I4s", data, 8)
    if length != 13 or tag != b"IHDR":
        raise ValueError(f"{path}: missing PNG header")
    width, height, depth, color, _compression, _filter, interlace = struct.unpack_from(
        ">IIBBBBB", data, 16
    )
    return width, height, depth, color, interlace


def read_png(path, decode):
    width, height, depth, color, interlace = png_info(path)
    if (depth, color, interlace) != (8, 6, 0):
        raise ValueError(
            f"{path}: expected non-interlaced RGBA8, got depth={depth} color={color} interlace={interlace}"
        )
    return (width, height), decode(path, (width, height))


def pixel_diff(expected, actual, width):
    count = 0
    first = None
    for y, (golden_row, rendered_row) in enumerate(zip(expected, actual)):
        if golden_row == rendered_row:
            continue
        for offset in range(0, width * 4, 4):
            if golden_row[offset : offset + 4] != rendered_row[offset : offset + 4]:
                count += 1
                if first is None:
                    first = (offset // 4, y)
    return count, first


def compare_png(rendered, golden, tools):
    if not rendered.is_file():
        return "missing-render", f"missing render: {rendered}"
    if not golden.is_file():
        return "missing-golden", f"missing golden: {golden.name}"
    try:
        rendered_size, rendered_rows = read_png(rendered, tools.png_filtered_rows)
        golden_size, golden_rows = read_png(golden, tools.png_filtered_rows)
    except (OSError, ValueError) as error:
        return "invalid", str(error)
    if rendered_size != golden_size:
        return (
            "different",
            f"{golden.name}: dimensions differ: rendered {rendered_size[0]}x{rendered_size[1]}, golden {golden_size[0]}x{golden_size[1]}",
        )
    # Equal filtered rows decode to equal pixels, so only decode when they differ.
    if rendered_rows != golden_rows:
        _, rendered_rows = read_png(rendered, tools.png_pixels)
        _, golden_rows = read_png(golden, tools.png_pixels)
    if rendered_rows == golden_rows:
        return "match", f"{golden.name}: match"
    count, first = pixel_diff(golden_rows, rendered_rows, golden_size[0])
    total = golden_size[0] * golden_size[1]
    percent = count * 100.0 / total
    return (
        "different",
        f"{golden.name}: {count}/{total} pixels differ ({percent:.3f}%), first at {first[0]},{first[1]}",
    )


def _png_chunk(tag, payload):
    return (
        struct.pack(">I", len(payload))
        + tag
        + payload
        + struct.pack(">I", zlib.crc32(tag + payload) & 0xFFFFFFFF)
    )


def write_test_png(path, rows):
    """Write tiny RGBA8 rows (each row a list of (r, g, b, a)) as a PNG."""
    height = len(rows)
    width = len(rows[0]) if height else 0
    raw = b"".join(
        b"\x00" + b"".join(bytes(pixel) for pixel in row) for row in rows
    )
    data = (
        b"\x89PNG\r\n\x1a\n"
        + _png_chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
        + _png_chunk(b"IDAT", zlib.compress(raw))
        + _png_chunk(b"IEND", b"")
    )
    path.write_bytes(data)
    return path


def run_self_test():
    """Exercise the compare logic on tiny generated PNGs; never renders."""
    try:
        tools = load_module(PNG_TOOLS, "sidenote_frame_contracts")
    except (OSError, RuntimeError, ValueError) as error:
        print(f"kit gallery self-test: FAIL (cannot load PNG tools: {error})")
        return 1
    checks = []

    def check(label, condition, detail=""):
        checks.append(bool(condition))
        mark = "ok" if condition else "FAIL"
        suffix = f" ({detail})" if detail and not condition else ""
        print(f"self-test {mark}: {label}{suffix}")

    golden_rows = [
        [(255, 0, 0, 255), (0, 255, 0, 255)],
        [(0, 0, 255, 255), (255, 255, 255, 255)],
    ]
    diff_rows = [
        [(255, 0, 0, 255), (0, 0, 0, 255)],
        [(0, 0, 255, 255), (255, 255, 255, 255)],
    ]
    with tempfile.TemporaryDirectory(prefix="kit-gallery-self-test-") as tmp:
        directory = Path(tmp)
        golden = write_test_png(directory / "kit-button-dark.png", golden_rows)
        same = write_test_png(directory / "same.png", golden_rows)
        different = write_test_png(directory / "different.png", diff_rows)
        tiny = write_test_png(directory / "tiny.png", [[(1, 2, 3, 255)]])
        invalid = directory / "invalid.png"
        invalid.write_bytes(b"not a png")

        status, line = compare_png(same, golden, tools)
        check("identical PNGs match", status == "match", line)

        status, line = compare_png(different, golden, tools)
        check(
            "one differing pixel is reported",
            status == "different" and "1/4 pixels differ" in line and "first at 1,0" in line,
            line,
        )

        status, line = compare_png(tiny, golden, tools)
        check(
            "dimension mismatch is reported",
            status == "different" and "dimensions differ" in line,
            line,
        )

        status, line = compare_png(same, directory / "missing-golden.png", tools)
        check("missing golden is reported", status == "missing-golden", line)

        status, line = compare_png(directory / "missing-render.png", golden, tools)
        check("missing render is reported", status == "missing-render", line)

        status, line = compare_png(invalid, golden, tools)
        check("invalid PNG is reported", status == "invalid", line)

        # Direct pixel_diff check on the rows decoded from the files above.
        _, golden_pixels = read_png(golden, tools.png_pixels)
        _, diff_pixels = read_png(different, tools.png_pixels)
        count, first = pixel_diff(golden_pixels, diff_pixels, 2)
        check("pixel_diff finds 1 pixel at 1,0", (count, first) == (1, (1, 0)), f"{count} {first}")

    jobs = [(scene, scene, WIDTH, "dark", HEIGHT, None) for scene in SCENES]
    expanded = list(fixed_review_jobs(jobs))
    check(
        "fixed_review_jobs yields dark+light at 1320 for every scene",
        len(expanded) == len(SCENES) * len(THEMES)
        and all(job[2] == WIDTH for job in expanded)
        and {job[3] for job in expanded} == set(THEMES)
        and {job[0] for job in expanded} == set(SCENES),
        f"{len(expanded)} jobs",
    )

    passed = sum(checks)
    print(f"kit gallery self-test: {passed}/{len(checks)} checks passed")
    return 0 if passed == len(checks) else 1


def update_golden(rendered, golden, tools):
    if not rendered.is_file():
        return False, f"missing render: {rendered}"
    try:
        read_png(rendered, tools.png_pixels)
    except (OSError, ValueError) as error:
        return False, str(error)
    GOLDENS.mkdir(parents=True, exist_ok=True)
    if rendered.resolve() != golden.resolve():
        shutil.copyfile(rendered, golden)
    return True, f"{golden.name}: updated"


def compare_or_update(directory, update):
    tools = load_module(PNG_TOOLS, "sidenote_frame_contracts")
    lines = []
    failures = 0
    matches = 0
    total = len(SCENES) * len(THEMES)
    for scene in SCENES:
        for theme in THEMES:
            rendered = rendered_png(directory, scene, theme)
            golden = GOLDENS / f"{scene}-{theme}.png"
            if update:
                ok, line = update_golden(rendered, golden, tools)
                status = "updated" if ok else "failed"
            else:
                status, line = compare_png(rendered, golden, tools)
                ok = status == "match"
            if ok:
                matches += 1
            else:
                failures += 1
            lines.append(f"{status}: {line}")
    action = "updated" if update else "matched"
    lines.append(f"kit gallery: {matches}/{total} images {action}; {failures} need attention")
    summary = directory / "kit-gallery-diff-summary.txt"
    summary.write_text("\n".join(lines) + "\n", encoding="utf-8")
    for line in lines:
        print(line)
    return failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, help="render into this directory, then compare")
    parser.add_argument("--render-dir", type=Path, help="compare an already rendered directory")
    parser.add_argument("--update", action="store_true", help="rewrite the checked-in goldens")
    parser.add_argument("--exe", type=Path, help="render with this sidenote executable")
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="exercise the compare logic on tiny generated PNGs without rendering",
    )
    args = parser.parse_args()
    if args.self_test:
        if (
            args.output is not None
            or args.render_dir is not None
            or args.exe is not None
            or args.update
        ):
            parser.error("--self-test cannot be combined with --output, --render-dir, --exe or --update")
        return run_self_test()
    if args.output is not None and args.render_dir is not None:
        parser.error("--output and --render-dir are mutually exclusive")
    if args.output is None and args.render_dir is None:
        parser.error("--output is required unless --render-dir is used")
    if args.exe is not None and args.render_dir is not None:
        parser.error("--exe only applies when rendering")
    try:
        if args.render_dir is not None:
            directory = args.render_dir.resolve()
        else:
            directory = args.output.resolve()
            directory.mkdir(parents=True, exist_ok=True)
            render(directory, args.exe)
            copy_canonical_renders(directory)
        if not directory.is_dir():
            raise RuntimeError(f"render directory does not exist: {directory}")
        return 1 if compare_or_update(directory, args.update) else 0
    except (OSError, RuntimeError, ValueError) as error:
        print(f"kit gallery: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
