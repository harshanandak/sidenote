#!/usr/bin/env python3
"""Render each named scene in dark and light via the direct headless exe flags.

For every SCENE this writes <scene>-dark.png, <scene>-light.png and, on the
dark render only, the --tree JSON <scene>-dark.json. This drives the exe
directly (see AGENTS.md) rather than render_settings_build.py --only, whose
names are render-page jobs with fixed sizes/heights and no --size flag.
"""
import argparse
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NAME = re.compile(r"[A-Za-z0-9-]+\Z")
SIZE = re.compile(r"\d+x\d+\Z")


def default_exe() -> str:
    env = os.environ.get("SIDENOTE_EXE")
    if env:
        return env
    built = ROOT / "target" / "debug" / ("sidenote.exe" if os.name == "nt" else "sidenote")
    return str(built) if built.exists() else "sidenote"


def size_arg(value: str) -> str:
    if not SIZE.fullmatch(value):
        raise argparse.ArgumentTypeError(f"size must be WIDTHxHEIGHT, got {value!r}")
    return value


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Render each SCENE in dark and light (tree JSON on dark only)."
    )
    parser.add_argument("scenes", nargs="+", metavar="SCENE", help="scene names, e.g. settings-general")
    parser.add_argument("--out", type=Path, default=ROOT / "artifacts" / "snap-set",
                        help="output directory (default: artifacts/snap-set)")
    parser.add_argument("--size", type=size_arg, default="1280x900",
                        help="window size WIDTHxHEIGHT passed to --size (default: 1280x900)")
    parser.add_argument("--exe", default=default_exe(),
                        help="sidenote binary (default: $SIDENOTE_EXE, else target/debug/sidenote if present, else PATH)")
    args = parser.parse_args()

    for scene in args.scenes:
        if not NAME.fullmatch(scene):
            parser.error(f"invalid scene name {scene!r}: use letters, digits and hyphens only")
    if len(set(args.scenes)) != len(args.scenes):
        parser.error("duplicate scene name")

    out = args.out.resolve()  # subprocesses run with cwd=ROOT
    out.mkdir(parents=True, exist_ok=True)
    for scene in args.scenes:
        for theme in ("dark", "light"):
            png = out / f"{scene}-{theme}.png"
            cmd = [args.exe, "--scene", scene, "--theme", theme,
                   "--size", args.size, "--snap", str(png)]
            if theme == "dark":
                cmd += ["--tree", str(out / f"{scene}-dark.json")]
            with tempfile.TemporaryDirectory(prefix="sidenote-snap-") as state:
                cmd[1:1] = ["--data-dir", state]
                print("+", " ".join(cmd), flush=True)
                result = subprocess.run(cmd, cwd=ROOT)
            if result.returncode:
                print(f"snap-set: {args.exe} failed for {scene} ({theme}) "
                      f"with exit code {result.returncode}", file=sys.stderr)
                return result.returncode
    return 0


if __name__ == "__main__":
    sys.exit(main())
