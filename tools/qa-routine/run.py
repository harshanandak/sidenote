#!/usr/bin/env python3
"""Standalone Routine User-Action QA Suite for the native Sidenote desktop binary.

Drives the real app offscreen (--data-dir/--meetings-dir/--peers-dir, NO --scene)
across fresh temp directories, verifying launch, personal Markdown notes attached to
a synthetic meeting entry (no audio recording), search result rows, projects, chats,
tasks, keyboard shortcuts, command palette, layout bounds, and dead clicks.
Log checks scan stdout/stderr only (no packet or network capture).
Uses Python 3 stdlib only. Leaves no orphan processes on success, failure, or timeout.
"""
from __future__ import annotations

import argparse
import http.client
from collections.abc import Callable
import contextlib
import json
import math
import os
import queue
import re
import runpy
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
SUITE_DIR = Path(__file__).resolve().parent
SCRIPTS_DIR = SUITE_DIR / "scripts"
FIXTURE_MEETING_ID = "1793678400000-1"
FIXTURE_MEETING_SRC = ROOT / "tools" / "ui-fixtures" / "screens" / "meetings" / FIXTURE_MEETING_ID

NOTE_V1_TOKEN = "QA_MD_TOKEN_V1"
NOTE_V2_TOKEN = "QA_MD_TOKEN_V2"
MISS_QUERY_DEFAULT = "QA_NO_MATCH_TOKEN_ZZZ"
PROJECT_NAME = "QA Atlas Project"
TASK_TITLE = "QA Followup Task"
PALETTE_QUERY = "QA Atlas"
NORTHWIND_ID = "1793955600000-1"
TRANSCRIPT_QUERY = "survey numbers"
EDITED_CONTEXT = "QA kept the revised launch plan."
PROJECT_TAB_MARKERS = {
    "project-tab-meetings": "No meetings linked yet",
    "project-tab-tasks": "No tasks in this project",
    "project-tab-decisions": "No decisions yet",
    "project-tab-overview": "Project context",
}
NEGATIVE_CONTROLS = (
    "tab-content",
    "tab-indicator",
    "palette-input",
    "palette-query",
    "palette-rows",
)

SETTINGS_PAGE_NAMES = (
    "General",
    "Meetings",
    "Prompt library",
    "Experimental features",
    "Tasks",
    "Models and agents",
    "Connected apps",
    "Recording",
    "Appearance and startup",
    "Sync",
    "Privacy and data",
    "Updates",
    "Diagnostics",
)

SETTINGS_PAGE_CONTENT = {
    "General": ("notes-identity", "feature-Tasks", "feature-People", "feature-Projects", "feature-Memory"),
    "Meetings": ("notes-options",),
    "Prompt library": ("prompt-list",),
    "Experimental features": ("feature-Annotations and pictures",),
    "Tasks": ("work-tasks-layout",),
    "Models and agents": ("ask-agent-row",),
    "Connected apps": ("mcp-connect",),
    "Recording": ("recorder-native-note",),
    "Appearance and startup": ("sidenote-theme-mode",),
    "Sync": ("this-pc-name",),
    "Privacy and data": ("notes-privacy",),
    "Updates": ("updates-section", "updates-unavailable"),
    "Diagnostics": ("response-times",),
}

SETTINGS_TAB_CONTENT = {
    ("Meetings", 0): ("notes-options",),
    ("Meetings", 1): ("feature-Daily check",),
    ("Recording", 0): ("meeting-engine",),
    ("Models and agents", 1): ("speech-models",),
}

FIXTURE_SCENES = (
    ("home-open", 900),
    ("home-collapsed", 900),
    ("sidebar-all", 900),
    ("sidebar-rail", 900),
    ("profile-menu", 900),
    ("live-starting", 900),
    ("live-recording", 900),
    ("live-notes-typed", 900),
    ("live-panel", 900),
    ("live-transcript-tab", 900),
    ("live-stopping", 900),
    ("live-ended", 900),
    ("meeting-parts-recording", 900),
    ("meeting-parts-paused", 900),
    ("meeting-parts-transcript", 900),
    ("meeting-parts-done", 900),
    ("screens-summary", 1200),
    ("screens-notes", 1200),
    ("screens-transcript", 1200),
    ("screens-more-menu", 1200),
    ("screens-toast", 1200),
    ("screens-home-more", 1200),
    ("screens-finder", 1200),
    ("screens-ask-focused", 1200),
    ("ask", 900),
    ("ask-focused", 900),
    ("ask-typed", 900),
    ("ask-picker", 900),
    ("ask-no-agent", 900),
    ("people-our-team", 1200),
    ("people-external", 1200),
    ("people-team-editor", 1200),
    ("company-overview", 1200),
    ("company-merge", 1200),
    ("project-menu", 1200),
    ("project-choices", 1200),
    ("tasks-v2-project", 1200),
    ("tasks-add", 1200),
    ("tasks-edit", 1200),
    ("tasks-menu", 1200),
    ("memory", 1400),
    ("memory-review", 1400),
    ("notes-settings-on", 1400),
    ("notes-meeting-done", 1200),
    ("annotation-note", 1200),
    ("annotations-empty", 900),
    ("notebook", 1200),
    ("settings-general", 900),
    ("settings-recording", 2200),
    ("settings-summaries", 1200),
    ("settings-tasks", 900),
    ("settings-engine", 4600),
    ("settings-prompts", 1800),
    ("settings-people", 1800),
    ("settings-helpers", 3200),
    ("settings-speech", 1400),
    ("settings-appearance", 900),
    ("settings-privacy", 1800),
    ("settings-updates", 900),
    ("settings-diagnostics", 1800),
    ("settings-search", 900),
    ("relay-pair-code", 900),
    ("relay-devices-mixed", 900),
)

GALLERY_STEP_NAMES = {
    "00_startup_empty_home": "startup-empty-home",
    "00_startup_empty_notes": "startup-empty-notes",
    "01_launch": "startup-populated-launch",
    "01b_startup_populated_notes": "startup-populated-notes",
}

CHECKS_META = {
    "log_scan": "stdout_stderr_and_sidenote_log",
    "audio_capture": False,
}

FATAL_LOG_PATTERNS = [
    re.compile(r"thread '.*' panicked at", re.IGNORECASE),
    re.compile(r"\bRUST_BACKTRACE\b"),
    re.compile(r"\buncaught\b.*\berror\b", re.IGNORECASE),
    re.compile(r"\bFATAL\b"),
    re.compile(r"\bHTTP/\d\.\d\s+5\d\d\b"),
    re.compile(r"\bstatus[=:]\s*5\d\d\b", re.IGNORECASE),
    re.compile(r"\blocal api\b.*\bfail", re.IGNORECASE),
    re.compile(r"Could not start the notes worker", re.IGNORECASE),
    re.compile(r"Could not open notes", re.IGNORECASE),
    re.compile(r"Could not save", re.IGNORECASE),
]

ERROR_LINE_PATTERNS = [
    re.compile(r"^\s*ERROR\b"),
    re.compile(r"\blevel=ERROR\b", re.IGNORECASE),
]


class QaFailure(Exception):
    def __init__(self, step: str, reason: str, code: int = 1, artifacts: dict[str, str] | None = None):
        super().__init__(reason)
        self.step = step
        self.reason = reason
        self.code = code
        self.artifacts = artifacts or {}


def default_exe() -> str:
    env = os.environ.get("SIDENOTE_EXE")
    if env:
        return env
    name = "sidenote.exe" if os.name == "nt" else "sidenote"
    for candidate in (
        ROOT / "target" / "debug" / name,
        ROOT / "target" / "x86_64-unknown-linux-gnu" / "debug" / name,
        ROOT / "target" / "release" / name,
    ):
        if candidate.exists():
            return str(candidate)
    return "sidenote"


def build_env(tmp_root: Path) -> dict[str, str]:
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("HEX_MEETING_", "HEX_MEETINGS_", "SIDENOTE_"))
    }
    dirs = {
        "home": tmp_root / "home",
        "config": tmp_root / "config",
        "data": tmp_root / "data",
        "cache": tmp_root / "cache",
        "state": tmp_root / "state",
        "meetings": tmp_root / "meetings",
        "peers": tmp_root / "peers",
        "appdata": tmp_root / "appdata",
        "localappdata": tmp_root / "localappdata",
        "tmp": tmp_root / "tmp",
    }
    for d in dirs.values():
        d.mkdir(parents=True, exist_ok=True)
    env.update(
        HOME=str(dirs["home"]),
        USERPROFILE=str(dirs["home"]),
        XDG_CONFIG_HOME=str(dirs["config"]),
        XDG_DATA_HOME=str(dirs["data"]),
        XDG_CACHE_HOME=str(dirs["cache"]),
        XDG_STATE_HOME=str(dirs["state"]),
        APPDATA=str(dirs["appdata"]),
        LOCALAPPDATA=str(dirs["localappdata"]),
        TMPDIR=str(dirs["tmp"]),
        TEMP=str(dirs["tmp"]),
        TMP=str(dirs["tmp"]),
        SIDENOTE_DATA_DIR=str(dirs["data"]),
        SIDENOTE_STATE_DIR=str(dirs["data"]),
        SIDENOTE_HEX_DIR=str(dirs["meetings"]),
        SIDENOTE_PEERS_DIR=str(dirs["peers"]),
        NO_COLOR="1",
    )
    return env


def seed_workspace(tmp_root: Path) -> None:
    data_dir = tmp_root / "data"
    meetings_dir = tmp_root / "meetings"
    config = {
        "version": 1,
        "features": {
            "tasks": True,
            "projects": True,
            "memory": True,
            "daily_check": True,
            "people": True,
            "annotations": True,
        },
    }
    (data_dir / "config.json").write_text(json.dumps(config, indent=2) + "\n", encoding="utf-8")
    dst = meetings_dir / FIXTURE_MEETING_ID
    fixture_root = FIXTURE_MEETING_SRC.parent
    if fixture_root.is_dir():
        shutil.copytree(fixture_root, meetings_dir, dirs_exist_ok=True)
    else:
        dst.mkdir(parents=True, exist_ok=True)
        (dst / "manifest.json").write_text(
            json.dumps(
                {
                    "schema_version": 1,
                    "id": FIXTURE_MEETING_ID,
                    "title": "Design sync",
                    "status": "complete",
                    "created_at_ms": 1793678400000,
                    "duration_ms": 1680000,
                },
                indent=2,
            ),
            encoding="utf-8",
        )
        (dst / "english-summary.json").write_text(
            json.dumps(
                {
                    "title": "Design sync",
                    "todo": [
                        {
                            "task": "Update the welcome screen mock",
                            "owner": "Priya",
                            "due": None,
                            "due_default": False,
                            "at": [],
                        }
                    ],
                },
                indent=2,
            ),
            encoding="utf-8",
        )
        (dst / "english-transcript.md").write_text(
            "# Full English transcript\n\n[00:00:07.000] Priya (English): Hello.\n",
            encoding="utf-8",
        )


def kill_process_tree(proc: subprocess.Popen[str]) -> None:
    if proc.poll() is not None:
        return
    try:
        if os.name == "nt":
            subprocess.run(
                ["taskkill", "/T", "/F", "/PID", str(proc.pid)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
                timeout=5,
            )
        else:
            os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
            try:
                proc.wait(timeout=2.0)
            except subprocess.TimeoutExpired:
                os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
    except (ProcessLookupError, PermissionError, OSError, subprocess.TimeoutExpired):
        try:
            proc.kill()
        except OSError:
            pass
    try:
        proc.wait(timeout=3.0)
    except subprocess.TimeoutExpired:
        pass


def check_logs(log_text: str) -> str | None:
    for line in log_text.splitlines():
        for pat in FATAL_LOG_PATTERNS:
            if pat.search(line):
                return f"fatal log line: {line.strip()[:200]}"
        for pat in ERROR_LINE_PATTERNS:
            if pat.search(line):
                return f"error log line: {line.strip()[:200]}"
    return None


def paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def png_pixel_variance(path: Path) -> float:
    data = path.read_bytes()
    if not data.startswith(b"\x89PNG\r\n\x1a\n"):
        raise ValueError("not a PNG")
    pos = 8
    width = height = bit_depth = color_type = interlace = None
    compressed = bytearray()
    try:
        while pos + 8 <= len(data):
            length, kind = struct.unpack(">I4s", data[pos:pos + 8])
            payload = data[pos + 8:pos + 8 + length]
            pos += 12 + length
            if kind == b"IHDR":
                width, height, bit_depth, color_type, _, _, interlace = struct.unpack(">IIBBBBB", payload)
            elif kind == b"IDAT":
                compressed.extend(payload)
            elif kind == b"IEND":
                break
        channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}.get(color_type)
        if not width or not height or bit_depth != 8 or interlace != 0 or channels is None:
            raise ValueError(f"unsupported PNG format width={width} height={height} depth={bit_depth} color={color_type} interlace={interlace}")
        stride = width * channels
        raw = zlib.decompress(bytes(compressed))
    except (struct.error, zlib.error) as exc:
        raise ValueError(f"invalid PNG data: {exc}") from exc
    if len(raw) < (stride + 1) * height:
        raise ValueError("truncated PNG scanlines")
    previous = bytearray(stride)
    offset = 0
    values: list[int] = []
    step = max(1, (width * height) // 20000)
    for y in range(height):
        filter_type = raw[offset]
        row = bytearray(raw[offset + 1:offset + 1 + stride])
        offset += stride + 1
        for x in range(stride):
            left = row[x - channels] if x >= channels else 0
            up = previous[x]
            upper_left = previous[x - channels] if x >= channels else 0
            if filter_type == 1:
                row[x] = (row[x] + left) & 0xFF
            elif filter_type == 2:
                row[x] = (row[x] + up) & 0xFF
            elif filter_type == 3:
                row[x] = (row[x] + ((left + up) // 2)) & 0xFF
            elif filter_type == 4:
                row[x] = (row[x] + paeth(left, up, upper_left)) & 0xFF
            elif filter_type != 0:
                raise ValueError(f"unknown PNG filter {filter_type}")
        for pixel in range(0, width, step):
            base = pixel * channels
            if color_type in (0, 3):
                values.append(row[base])
            elif color_type == 4:
                values.append(row[base])
            else:
                values.append((row[base] * 299 + row[base + 1] * 587 + row[base + 2] * 114) // 1000)
        previous = row
    if len(values) < 2:
        raise ValueError("PNG has too little pixel data")
    mean = sum(values) / len(values)
    return sum((value - mean) ** 2 for value in values) / len(values)


def gallery_base(step: str) -> str:
    if step.startswith(("fx_", "dx_")):
        return step[3:]
    if step in GALLERY_STEP_NAMES:
        return GALLERY_STEP_NAMES[step]
    base = re.sub(r"^\d+[a-z]?_", "", step).replace("_", "-")
    return base if "-" in base else f"{base}-view"


def gallery_tree_payload(path: Path) -> dict[str, Any]:
    payload = json.loads(path.read_text(encoding="utf-8"))
    if isinstance(payload, dict) and isinstance(payload.get("tree"), dict):
        return payload["tree"]
    return payload if isinstance(payload, dict) else {}


def artifact_validation_result(png: Path) -> tuple[bool, str | None, bool]:
    """Return (failed, reason, validated); unvalidated captures are never coverage."""
    validation_path = png.with_suffix(".validation")
    if validation_path.is_file():
        try:
            payload = json.loads(validation_path.read_text(encoding="utf-8"))
            if isinstance(payload, dict) and isinstance(payload.get("failed_attempt"), bool):
                reason = payload.get("reason")
                return payload["failed_attempt"], reason if isinstance(reason, str) else None, True
        except (OSError, json.JSONDecodeError):
            pass
    tree_path = png.with_suffix(".json")
    if tree_path.is_file():
        try:
            payload = json.loads(tree_path.read_text(encoding="utf-8"))
            capture = payload.get("capture") if isinstance(payload, dict) else None
            if isinstance(capture, dict) and isinstance(capture.get("failed_attempt"), bool):
                reason = capture.get("validation_error")
                return capture["failed_attempt"], reason if isinstance(reason, str) else None, True
        except (OSError, json.JSONDecodeError):
            pass
    return False, None, False


def strip_failed_suffix(base: str) -> str:
    for suffix in ("_FAILED", "-FAILED"):
        if base.endswith(suffix):
            return base[: -len(suffix)]
    return base


def gallery_check_result(png: Path, variance: float) -> dict[str, Any]:
    result: dict[str, Any] = {
        "non_blank": "pass" if variance >= 0.5 else f"fail variance={variance:.3f}",
        "layout": "not-checked",
        "errors": "not-checked",
    }
    tree_path = png.with_suffix(".json")
    if tree_path.is_file():
        try:
            tree = gallery_tree_payload(tree_path)
            elems = elements_list(tree)
            bad_rects = []
            for el in elems:
                rect = el.get("rect")
                if not isinstance(rect, list) or len(rect) != 4:
                    continue
                if any(not isinstance(v, (int, float)) or not math.isfinite(v) for v in rect) or rect[2] < 0 or rect[3] < 0:
                    bad_rects.append(str(el.get("key") or el.get("path") or "unnamed"))
            if not elems:
                result["layout"] = "fail empty tree"
            elif bad_rects:
                result["layout"] = "fail invalid rects: " + ", ".join(bad_rects[:3])
            else:
                result["layout"] = f"pass ({len(elems)} elements)"
        except (OSError, json.JSONDecodeError) as exc:
            result["layout"] = f"fail unreadable tree: {exc}"
    log_path = png.with_suffix(".log")
    if log_path.is_file():
        try:
            log_error = check_logs(log_path.read_text(encoding="utf-8", errors="replace"))
            result["errors"] = "pass (no fatal/error lines)" if log_error is None else f"fail {log_error}"
        except OSError as exc:
            result["errors"] = f"fail unreadable log: {exc}"
    return result


def write_gallery_index(gallery: Path, entries: list[dict[str, Any]], counts: dict[str, dict[str, int]]) -> None:
    lines = [
        "# Sidenote routine QA gallery",
        "",
        "Labels describe how each image was produced: `desktop` is a real X11 window,",
        "`headless` is `--snap`/`--tree` against real isolated state, and `fixture` is a",
        "synthesized `--scene` render. `-FAILED` files are failed capture/navigation attempts",
        "and are not counted as coverage.",
        "",
        "## Coverage counts",
        "",
        "```json",
        json.dumps(counts, indent=2, sort_keys=True),
        "```",
        "",
        "## Files",
        "",
        "| File | Label | Area | Check result | Bytes | Pixel variance |",
        "| --- | --- | --- | --- | ---: | ---: |",
    ]
    for entry in entries:
        checks = entry["checks"]
        failure_text = entry.get("validation_error")
        failure_prefix = ""
        if entry["failed_attempt"]:
            failure_prefix = "failed attempt"
            if failure_text:
                failure_prefix += f" ({str(failure_text).replace('|', '/')})"
            failure_prefix += "; "
        check_text = "; ".join(
            [
                failure_prefix + f"non-blank {checks['non_blank']}",
                f"layout {checks['layout']}",
                f"errors {checks['errors']}",
            ]
        )
        lines.append(
            f"| [{entry['png']}]({entry['png']}) | `{entry['kind']}` | `{entry['area']}` | {check_text} | {entry['bytes']} | {entry['pixel_variance']:.3f} |"
        )
    (gallery / "index.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


GALLERY_FILES_MANIFEST = "gallery-files.json"
GALLERY_GENERATED_BASENAMES = {
    "gallery-manifest.jsonl",
    "coverage-counts.json",
    "index.md",
    GALLERY_FILES_MANIFEST,
}


def gallery_check_failures(checks: dict[str, Any]) -> list[str]:
    failures = []
    for name, value in checks.items():
        if isinstance(value, str) and value.startswith("fail"):
            failures.append(f"{name} {value}")
    return failures


def gallery_owned_files(gallery: Path) -> set[str]:
    """Files known to be generated by an earlier publication; never operator files."""
    owned = set(GALLERY_GENERATED_BASENAMES)
    state_path = gallery / GALLERY_FILES_MANIFEST
    if state_path.is_file():
        try:
            payload = json.loads(state_path.read_text(encoding="utf-8"))
            files = payload.get("files") if isinstance(payload, dict) else None
            if isinstance(files, list):
                owned.update(name for name in files if isinstance(name, str) and Path(name).name == name)
        except (OSError, json.JSONDecodeError):
            pass
    legacy_manifest = gallery / "gallery-manifest.jsonl"
    if legacy_manifest.is_file():
        try:
            for line in legacy_manifest.read_text(encoding="utf-8").splitlines():
                try:
                    entry = json.loads(line)
                except json.JSONDecodeError:
                    continue
                png = entry.get("png") if isinstance(entry, dict) else None
                if isinstance(png, str) and Path(png).name == png:
                    owned.add(png)
                    owned.update(f"{Path(png).stem}{suffix}" for suffix in (".log", ".json", ".variance", ".kind", ".validation"))
        except OSError:
            pass
    return owned


def commit_gallery_stage(gallery: Path, stage: Path) -> None:
    """Atomically swap in a complete staged inventory while preserving operator files."""
    gallery.parent.mkdir(parents=True, exist_ok=True)
    staged = {path.name for path in stage.iterdir()}
    backup: Path | None = None
    if gallery.exists() or gallery.is_symlink():
        if not gallery.is_dir():
            raise ValueError(f"gallery path exists and is not a directory: {gallery}")
        owned = gallery_owned_files(gallery)
        for source in sorted(gallery.iterdir()):
            if source.name in owned or source.name in staged:
                continue
            target = stage / source.name
            if source.is_dir() and not source.is_symlink():
                shutil.copytree(source, target, symlinks=True)
            elif source.is_file() or source.is_symlink():
                shutil.copy2(source, target, follow_symlinks=False)
        backup = gallery.parent / f".{gallery.name}-previous-{os.getpid()}-{time.time_ns()}"
        os.rename(gallery, backup)
        try:
            os.rename(stage, gallery)
        except Exception:
            os.rename(backup, gallery)
            raise
        shutil.rmtree(backup)
    else:
        os.rename(stage, gallery)


def publish_gallery(gallery: Path, tmp_root: Path) -> tuple[int, dict[str, dict[str, int]], list[dict[str, str]]]:
    artifacts_dir = tmp_root / "artifacts"
    counts: dict[str, dict[str, int]] = {"desktop": {}, "headless": {}, "fixture": {}}
    validation_failures: list[dict[str, str]] = []
    if not artifacts_dir.is_dir():
        return 0, counts, validation_failures
    gallery.parent.mkdir(parents=True, exist_ok=True)
    stage = Path(tempfile.mkdtemp(prefix=f".{gallery.name}-staging-", dir=str(gallery.parent)))
    try:
        count = 0
        entries: list[dict[str, Any]] = []
        copied_logs: set[str] = set()
        manifest = (stage / "gallery-manifest.jsonl").open("w", encoding="utf-8")
        with manifest:
            for png in sorted(artifacts_dir.glob("*.png")):
                kind_file = png.with_suffix(".kind")
                kind = kind_file.read_text(encoding="utf-8").strip() if kind_file.is_file() else ("fixture" if png.stem.startswith("fx_") else "headless")
                if kind not in {"desktop", "headless", "fixture"}:
                    raise ValueError(f"unknown evidence kind {kind!r} for {png.name}")
                base = gallery_base(png.stem)
                validation_failed, validation_reason, validated = artifact_validation_result(png)
                variance_file = png.with_suffix(".variance")
                variance = float(variance_file.read_text(encoding="utf-8")) if variance_file.is_file() else png_pixel_variance(png)
                checks = gallery_check_result(png, variance)
                check_failures = gallery_check_failures(checks)
                publication_issues = []
                if not validated:
                    publication_issues.append("missing positive capture validation")
                publication_issues.extend(check_failures)
                failed_attempt = validation_failed or bool(publication_issues)
                if publication_issues:
                    validation_reason = "; ".join(part for part in [validation_reason, *publication_issues] if part)
                    validation_failures.append({"step": png.stem, "reason": validation_reason or "gallery validation failed"})
                coverage_base = strip_failed_suffix(base)
                target = stage / (f"{coverage_base}-{kind}-FAILED.png" if failed_attempt else f"{coverage_base}-{kind}.png")
                shutil.copy2(png, target)
                for suffix in (".log", ".json", ".variance", ".kind", ".validation"):
                    source = png.with_suffix(suffix)
                    if source.is_file():
                        shutil.copy2(source, target.with_suffix(suffix))
                        if suffix == ".log":
                            copied_logs.add(str(source))
                area = coverage_base.split("-", 1)[0]
                if not failed_attempt:
                    counts[kind][area] = counts[kind].get(area, 0) + 1
                entry = {
                    "step": png.stem,
                    "area": area,
                    "kind": kind,
                    "png": target.name,
                    "bytes": target.stat().st_size,
                    "pixel_variance": round(variance, 3),
                    "failed_attempt": failed_attempt,
                    "validation_error": validation_reason,
                    "checks": checks,
                }
                entries.append(entry)
                manifest.write(json.dumps(entry, separators=(",", ":")) + "\n")
                count += 1
        for log in sorted(artifacts_dir.glob("*.log")):
            if str(log) not in copied_logs:
                shutil.copy2(log, stage / log.name)
        for target_name, source in (
            ("sidenote-app.log", tmp_root / "data" / "sidenote.log"),
            ("serve-sidenote-app.log", tmp_root / "serve" / "data" / "sidenote.log"),
        ):
            if source.is_file():
                shutil.copy2(source, stage / target_name)
        (stage / "coverage-counts.json").write_text(json.dumps(counts, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        write_gallery_index(stage, entries, counts)
        generated = sorted(path.name for path in stage.iterdir() if path.is_file())
        (stage / GALLERY_FILES_MANIFEST).write_text(json.dumps({"files": generated + [GALLERY_FILES_MANIFEST]}, indent=2) + "\n", encoding="utf-8")
        commit_gallery_stage(gallery, stage)
        return count, counts, validation_failures
    finally:
        shutil.rmtree(stage, ignore_errors=True)

def load_tree(path: Path) -> dict[str, Any]:
    return json.loads(path.read_text(encoding="utf-8"))


def elements_list(tree: dict[str, Any]) -> list[dict[str, Any]]:
    elems = tree.get("elements")
    if isinstance(elems, list):
        return elems
    return []


def find_key(tree: dict[str, Any], key: str) -> dict[str, Any] | None:
    for el in elements_list(tree):
        if el.get("key") == key:
            return el
    return None


def find_keys_prefix(tree: dict[str, Any], prefix: str) -> list[dict[str, Any]]:
    return [el for el in elements_list(tree) if isinstance(el.get("key"), str) and el["key"].startswith(prefix)]


def element_text(el: dict[str, Any]) -> str:
    parts = [el.get(field) for field in ("text", "label", "value", "help")]
    return " ".join(p for p in parts if isinstance(p, str) and p)


def non_input_text(tree: dict[str, Any], exclude_keys: set[str]) -> str:
    parts: list[str] = []
    for el in elements_list(tree):
        if el.get("key") in exclude_keys:
            continue
        t = element_text(el)
        if t:
            parts.append(t)
    return "\n".join(parts)


def all_text(tree: dict[str, Any]) -> str:
    return non_input_text(tree, set())


def is_live_element(el: dict[str, Any]) -> bool:
    return el.get("exiting") is not True and el.get("inert") is not True


def live_all_text(tree: dict[str, Any]) -> str:
    parts: list[str] = []
    for el in elements_list(tree):
        if not is_live_element(el):
            continue
        t = element_text(el)
        if t:
            parts.append(t)
    return "\n".join(parts)


def validate_settings_page_tree(tree: dict[str, Any], page: str, content_keys: tuple[str, ...]) -> str | None:
    title = find_key(tree, "settings-title")
    if title is None:
        return "missing settings-title element"
    actual = title.get("text")
    if actual != page:
        return f"settings-title shows {actual!r}, expected active page {page!r}"
    if content_keys and not any((el := find_key(tree, key)) is not None and is_live_element(el) for key in content_keys):
        return f"active Settings page {page!r} missing content element (expected one of {', '.join(content_keys)})"
    return None


def validate_settings_tab_tree(tree: dict[str, Any], tab: int, content_keys: tuple[str, ...]) -> str | None:
    key = f"settings-tab-{tab}"
    tab_el = find_key(tree, key)
    if tab_el is None:
        return f"missing Settings tab {key!r}"
    if tab_el.get("itemSelected") is not True:
        return f"Settings tab {key!r} is not the active tab"
    if content_keys and not any((el := find_key(tree, content_key)) is not None and is_live_element(el) for content_key in content_keys):
        return f"active Settings tab {key!r} missing content element (expected one of {', '.join(content_keys)})"
    return None


def validate_settings_tree(tree: dict[str, Any], page: str, tab: int | None = None) -> str | None:
    page_content_keys = SETTINGS_PAGE_CONTENT.get(page, ()) if tab is None else ()
    error = validate_settings_page_tree(tree, page, page_content_keys)
    if error is not None:
        return error
    if tab is not None:
        return validate_settings_tab_tree(tree, tab, SETTINGS_TAB_CONTENT.get((page, tab), ()))
    return None


def tree_signature(tree: dict[str, Any]) -> str:
    items = []
    for el in elements_list(tree):
        items.append((el.get("key"), el.get("text"), el.get("checked"), el.get("rect")))
    return json.dumps(items, separators=(",", ":"), sort_keys=False)


def rect_values(rect: Any) -> list[float] | None:
    if not isinstance(rect, list) or len(rect) != 4:
        return None
    if any(not isinstance(v, (int, float)) or not math.isfinite(v) for v in rect):
        return None
    return [float(v) for v in rect]


def rects_close(a: Any, b: Any, tolerance: float) -> bool:
    av = rect_values(a)
    bv = rect_values(b)
    if av is None or bv is None:
        return False
    return all(abs(x - y) <= tolerance for x, y in zip(av, bv))


def validate_sidebar_all_chats_geometry(tree: dict[str, Any]) -> str | None:
    all_row = find_key(tree, "nav-all-chats")
    if all_row is None or not is_live_element(all_row):
        return "missing live nav-all-chats row"
    all_rect = rect_values(all_row.get("rect"))
    if all_rect is None:
        return "nav-all-chats row has no finite rect"

    predecessors = []
    for row in find_keys_prefix(tree, "nav-chat-"):
        rect = rect_values(row.get("rect"))
        if is_live_element(row) and rect is not None:
            predecessors.append((rect, str(row.get("key"))))
    if predecessors:
        predecessor_rect, predecessor = max(predecessors, key=lambda item: item[0][1])
        expected_gap = 1.0
    else:
        header = find_key(tree, "nav-mode-chats")
        if header is None or not is_live_element(header):
            return "missing live nav-mode-chats header"
        predecessor_rect = rect_values(header.get("rect"))
        if predecessor_rect is None:
            return "nav-mode-chats header has no finite rect"
        predecessor = "nav-mode-chats"
        expected_gap = 8.0

    gap = all_rect[1] - (predecessor_rect[1] + predecessor_rect[3])
    if abs(gap - expected_gap) > 0.75:
        return f"nav-all-chats vertical gap after {predecessor} is {gap:.2f}px, expected {expected_gap:.2f}px"
    return None


def assert_layout_sane(tree: dict[str, Any], step: str, artifacts: dict[str, str]) -> None:
    elems = elements_list(tree)
    if not elems:
        raise QaFailure(step, "empty accessibility/layout tree", artifacts=artifacts)
    for el in elems:
        rect = el.get("rect")
        if not isinstance(rect, list) or len(rect) != 4:
            continue
        x, y, w, h = rect
        if any(not isinstance(v, (int, float)) or not math.isfinite(v) for v in rect):
            raise QaFailure(
                step,
                f"non-finite rect {rect} on element {el.get('key')!r}",
                artifacts=artifacts,
            )
        if w < 0 or h < 0:
            raise QaFailure(
                step,
                f"negative size rect {rect} on element {el.get('key')!r}",
                artifacts=artifacts,
            )


def run_step(
    *,
    step: str,
    exe: str,
    tmp_root: Path,
    env: dict[str, str],
    script_path: Path | None,
    step_deadline: float,
    total_deadline_at: float,
    at: str = "mark:end",
    size: str = "1280x900",
    theme: str = "dark",
    scene: str | None = None,
    artifacts_dir: Path | None = None,
) -> tuple[dict[str, Any], dict[str, str], str]:
    artifacts_dir = artifacts_dir or tmp_root / "artifacts"
    artifacts_dir.mkdir(parents=True, exist_ok=True)
    snap_path = artifacts_dir / f"{step}.png"
    tree_path = artifacts_dir / f"{step}.json"
    log_path = artifacts_dir / f"{step}.log"
    app_log_path = tmp_root / "data" / "sidenote.log"
    app_log_offset = app_log_path.stat().st_size if app_log_path.is_file() else 0
    artifacts = {
        "screenshot": str(snap_path),
        "tree": str(tree_path),
        "log": str(log_path),
        "app_log": str(app_log_path),
    }

    remaining_total = total_deadline_at - time.monotonic()
    if remaining_total <= 0:
        raise QaFailure(step, "total deadline exceeded before step start", code=124, artifacts=artifacts)
    timeout = min(step_deadline, remaining_total)

    cmd = [
        exe,
        "--data-dir", str(tmp_root / "data"),
        "--meetings-dir", str(tmp_root / "meetings"),
        "--peers-dir", str(tmp_root / "peers"),
    ]
    if scene is not None:
        cmd += ["--scene", scene]
    cmd += [
        "--size", size,
        "--theme", theme,
        "--scale", "1",
    ]
    if script_path is not None:
        cmd += [
            "--script", str(script_path),
            "--at", at,
            "--realtime",
        ]
    cmd += [
        "--snap", str(snap_path),
        "--tree", str(tree_path),
    ]

    popen_kwargs: dict[str, Any] = {
        "env": env,
        "cwd": str(ROOT),
        "stdout": subprocess.PIPE,
        "stderr": subprocess.STDOUT,
        "encoding": "utf-8",
        "errors": "replace",
    }
    if os.name == "nt":
        popen_kwargs["creationflags"] = (
            subprocess.CREATE_NO_WINDOW | subprocess.CREATE_NEW_PROCESS_GROUP
        )
    else:
        popen_kwargs["start_new_session"] = True

    proc: subprocess.Popen[str] | None = None
    output = ""
    try:
        proc = subprocess.Popen(cmd, **popen_kwargs)
        try:
            output, _ = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired as exc:
            kill_process_tree(proc)
            if exc.stdout:
                output = exc.stdout if isinstance(exc.stdout, str) else exc.stdout.decode("utf-8", errors="replace")
            log_path.write_text(output, encoding="utf-8")
            hint = " (possible Linux --snap hang; see issue #1592)" if sys.platform.startswith("linux") else ""
            raise QaFailure(
                step,
                f"step timed out after {timeout:.2f}s{hint}",
                code=124,
                artifacts=artifacts,
            ) from exc
    except QaFailure:
        raise
    except OSError as exc:
        log_path.write_text(str(exc), encoding="utf-8")
        raise QaFailure(step, f"failed to launch binary: {exc}", artifacts=artifacts) from exc
    finally:
        if proc is not None and proc.poll() is None:
            kill_process_tree(proc)

    log_path.write_text(output, encoding="utf-8")

    if proc.returncode != 0:
        raise QaFailure(step, f"process exited with code {proc.returncode}", artifacts=artifacts)

    log_err = check_logs(output)
    if log_err:
        raise QaFailure(step, log_err, artifacts=artifacts)

    if app_log_path.is_file():
        with app_log_path.open("rb") as fh:
            fh.seek(app_log_offset)
            new_app_log = fh.read().decode("utf-8", errors="replace")
        app_log_err = check_logs(new_app_log)
        if app_log_err:
            raise QaFailure(step, f"sidenote.log {app_log_err}", artifacts=artifacts)

    if not snap_path.is_file() or snap_path.stat().st_size == 0:
        raise QaFailure(step, "screenshot was not written or is empty", artifacts=artifacts)
    try:
        variance = png_pixel_variance(snap_path)
    except ValueError as exc:
        raise QaFailure(step, f"screenshot could not be decoded: {exc}", artifacts=artifacts) from exc
    if variance < 0.5:
        raise QaFailure(step, f"screenshot is blank or nearly blank (pixel variance {variance:.3f})", artifacts=artifacts)
    snap_path.with_suffix(".variance").write_text(f"{variance:.6f}\n", encoding="utf-8")
    snap_path.with_suffix(".kind").write_text(("fixture" if scene is not None else "headless") + "\n", encoding="utf-8")
    if not tree_path.is_file() or tree_path.stat().st_size == 0:
        raise QaFailure(step, "tree JSON was not written or is empty", artifacts=artifacts)

    try:
        tree = load_tree(tree_path)
    except json.JSONDecodeError as exc:
        raise QaFailure(step, f"invalid tree JSON: {exc}", artifacts=artifacts) from exc

    assert_layout_sane(tree, step, artifacts)
    validation = {"step": step, "failed_attempt": False, "reason": None}
    snap_path.with_suffix(".validation").write_text(json.dumps(validation, indent=2) + "\n", encoding="utf-8")
    return tree, artifacts, output


def write_script(tmp_root: Path, name: str, events: list[dict[str, Any]]) -> Path:
    path = tmp_root / "scripts" / f"{name}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    prepared: list[dict[str, Any]] = []
    for event in events:
        item = dict(event)
        if item.get("type") == "tap" and item.get("key") and "wait_s" not in item:
            item["wait_s"] = 3.0
        prepared.append(item)
    path.write_text(json.dumps({"events": prepared}, indent=2) + "\n", encoding="utf-8")
    return path


def finder_row_choice(tree: dict[str, Any], query: str) -> int | None:
    """Return the Down-key count from the first result in the desktop palette."""
    # Entry::key encodes a Target. finder::overlay emits rows in cursor order.
    rows = (row for row in find_keys_prefix(tree, "finder-row-") if is_live_element(row))
    wanted = query.casefold()
    matches = []
    for index, row in enumerate(rows):
        label = str(row.get("label") or "").casefold()
        if label == wanted:
            return index
        if wanted in label:
            matches.append((1, index))
            continue
        path = row.get("path")
        if not path:
            continue
        parts = [label]
        for child in elements_list(tree):
            if is_live_element(child) and str(child.get("path", "")).startswith(path + "/"):
                for field in ("text", "label", "value", "name"):
                    value = child.get(field)
                    if isinstance(value, str) and value:
                        parts.append(value.casefold())
        if wanted in " ".join(dict.fromkeys(parts)):
            matches.append((2, index))
    return min(matches)[1] if matches else None


def finder_events(query: str, activation: dict[str, Any]) -> list[dict[str, Any]]:
    return [
        {"t": 0.2, "type": "tap", "key": "nav-home"},
        {"t": 0.5, "type": "key", "name": "k", "cmd": True},
        {"t": 0.8, "type": "tap", "key": "finder-input"},
        {"t": 1.0, "paste": query},
        {"t": 1.8, **activation},
        {"t": 2.8, "type": "mark", "name": "end"},
    ]


def require_live_node(
    step: str, tree: dict[str, Any], artifacts: dict[str, str], key: str, *, within: str | None = None,
) -> dict[str, Any]:
    node = find_key(tree, key)
    if not node or not is_live_element(node):
        raise QaFailure(step, f"missing live element {key!r}", artifacts=artifacts)
    if within:
        parent = require_live_node(step, tree, artifacts, within)
        path = parent.get("path")
        if not path or not str(node.get("path", "")).startswith(path + "/"):
            raise QaFailure(step, f"expected {key!r} inside {within!r}", artifacts=artifacts)
    return node


def require_live_text(
    step: str, tree: dict[str, Any], artifacts: dict[str, str], key: str, expected: str,
    *, within: str | None = None,
) -> None:
    """Scope text to the destination control, excluding list rows and outgoing views."""
    node = require_live_node(step, tree, artifacts, key, within=within)
    path = node.get("path")
    for el in elements_list(tree):
        if el is node or (path and str(el.get("path", "")).startswith(path + "/")):
            if is_live_element(el) and el.get("text") == expected:
                return
    raise QaFailure(step, f"expected live {key!r} with text {expected!r}", artifacts=artifacts)


def check_finder_destinations(dynamic_step: Callable) -> None:
    # The same query also yields a Meeting hit. Tap the specific Transcript target.
    transcript = "08_finder_transcript"

    def transcript_open(tree, art):
        require_live_node(transcript, tree, art, "meeting-view")
        require_live_node(transcript, tree, art, f"more-meeting-{NORTHWIND_ID}-button")
        require_live_text(
            transcript, tree, art, "line-1",
            "Thanks, Maya. I have the survey numbers ready when we get to them.",
            within="transcript-panel",
        )

    dynamic_step(
        transcript,
        finder_events(TRANSCRIPT_QUERY, {
            "type": "tap", "key": f'finder-row-Transcript("{NORTHWIND_ID}", 1, false)',
        }),
        absent_keys=("finder",),
        validate=transcript_open,
    )
    task = "08_finder_task"

    def task_open(tree, art):
        require_live_node(task, tree, art, "tasks-panel", within="tasks-pane")
        require_live_text(task, tree, art, "ptitle", TASK_TITLE, within="tasks-panel")
        action = require_live_node(task, tree, art, "pdone", within="tasks-panel")
        if action.get("label") != "Mark not done":
            raise QaFailure(task, "expected the completed manual task", artifacts=art)

    dynamic_step(
        task, finder_events(TASK_TITLE, {"type": "key", "name": "Enter"}),
        absent_keys=("finder",),
        validate=task_open,
    )


def seed_edited_summary(root: Path) -> Path:
    # Match summary_edits::Records and the NeedsClick receipt from notes::queue.
    data = root / "data"
    folder = root / "meetings" / NORTHWIND_ID
    folder.mkdir()
    source = FIXTURE_MEETING_SRC.parent / NORTHWIND_ID
    for name in ("manifest.json", "english-transcript.md"):
        shutil.copyfile(source / name, folder / name)
    base = "QA proposed the launch plan."
    summary = {"title": "Northwind onboarding review", "context": [base]}
    (folder / "english-summary.json").write_text(json.dumps(summary), encoding="utf-8")
    edit = {
        "meeting": NORTHWIND_ID, "field": "context", "base": base, "text": EDITED_CONTEXT,
        "history": [{"text": EDITED_CONTEXT, "by": "you", "request": None, "at": "2026-11-22T00:00:00Z"}],
    }
    (data / "summary-edits.json").write_text(
        json.dumps({"edits": {f"{NORTHWIND_ID}/context": edit}}), encoding="utf-8",
    )
    # request_problem requires an offered selection even before showing consent.
    config = {
        "version": 1,
        "features": {},
        "notes": {"engine": "app", "helper": "claude", "auto": False, "enabled_at_ms": 1},
    }
    (data / "config.json").write_text(json.dumps(config), encoding="utf-8")
    job = data / "local" / "notes-jobs" / f"{NORTHWIND_ID}.json"
    job.parent.mkdir(parents=True)
    job.write_text(json.dumps({
        "state": "needs_click", "message": "summary edits need confirmation",
        "generation": "0" * 32, "request": None, "helper": None, "next_try_at": None,
        "replace_summary": True, "attempts": 0, "model": "", "instructions": "default", "updated_at": 1,
    }), encoding="utf-8")
    return job


def check_edited_summary(root: Path, dynamic_step: Callable) -> None:
    profile = root / "edited-summary"
    env = build_env(profile)
    job = seed_edited_summary(profile)
    waiting = job.read_bytes()
    prior_generation = json.loads(waiting)["generation"]
    summary = profile / "meetings" / NORTHWIND_ID / "english-summary.json"
    original = summary.read_bytes()
    dialog = ("regenerate-dialog", "regenerate-keep", "regenerate-confirm")
    refused = "09_summary_refused"
    prompt = "09_summary_prompt"
    cancel = "09_summary_cancel"
    confirm = "09_summary_confirm"

    def valid_hex(value, size):
        return isinstance(value, str) and len(value) == size and re.fullmatch("[0-9a-f]+", value)

    def validate(step, tree, art):
        if not summary.is_file() or summary.read_bytes() != original:
            raise QaFailure(step, "generated summary changed before publication", artifacts=art)
        if step != confirm and (not job.is_file() or job.read_bytes() != waiting):
            raise QaFailure(step, "waiting job changed without consent", artifacts=art)
        if step == prompt:
            require_live_text(step, tree, art, "regenerate-dialog", "Write the notes again?")
            require_live_text(
                step, tree, art, "regenerate-dialog",
                "You edited this summary. Edits to lines that change will no longer show.",
            )
            for button in dialog[1:]:
                require_live_node(step, tree, art, button, within="regenerate-dialog")
            return

        require_live_node(step, tree, art, "meeting-view")
        require_live_node(step, tree, art, f"more-meeting-{NORTHWIND_ID}-button")
        require_live_text(step, tree, art, "ctx-0", EDITED_CONTEXT)
        if step != confirm:
            require_live_node(step, tree, art, "notes-state-retry", within="notes-state-banner")
            require_live_text(step, tree, art, "notes-state-banner", "Your edits were kept")
            if step == refused:
                require_live_text(
                    step, tree, art, "notes-state-banner",
                    "Meeting summaries are off. Choose an agent in Meeting summary settings, then try again.",
                )
            return

        try:
            receipt = json.loads(job.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            raise QaFailure(confirm, f"cannot read replacement job: {exc}", artifacts=art) from exc
        if not (
            isinstance(receipt, dict)
            and receipt.get("state") == "queued"
            and receipt.get("request") == "try_again"
            and receipt.get("replace_summary") is True
            and receipt.get("helper") == "claude"
            and receipt.get("generation") != prior_generation
            and valid_hex(receipt.get("generation"), 32)
            and valid_hex(receipt.get("input_revision"), 64)
            and valid_hex(receipt.get("edit_consent"), 64)
        ):
            raise QaFailure(confirm, "missing queued replacement with edit consent", artifacts=art)

    def attempt(step, choice=None):
        # Headless setup skips refresh. scene_screens reads notes_status and
        # selects Northwind without replacing the real notes request handler.
        events = [{"t": 0.5, "type": "tap", "key": "notes-state-retry"}]
        if choice:
            events.append({"t": 1.3, "type": "tap", "key": choice})
        events.append({"t": 2.3, "type": "mark", "name": "end"})
        absent = () if step == prompt else dialog
        if step == confirm:
            absent += ("notes-state-retry",)
        return dynamic_step(
            step, events, scene="screens-summary", workspace=(profile, env),
            absent_keys=absent,
            validate=lambda tree, art: validate(step, tree, art),
        )

    # run_pending takes worker.lock before consuming any jobs. Windows opens it
    # with share_mode(0), so an existing open handle also excludes that writer.
    with (job.parent / "worker.lock").open("xb") as lock:
        if os.name != "nt":
            import fcntl
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        try:
            # A valid profile without a selected helper must refuse the same tap.
            settings = profile / "data" / "config.json"
            enabled = settings.read_bytes()
            disabled = json.loads(enabled)
            disabled["notes"]["helper"] = None
            settings.write_text(json.dumps(disabled), encoding="utf-8")
            if attempt(refused) is None:
                return
            settings.write_bytes(enabled)
            if attempt(prompt) is None or attempt(cancel, "regenerate-keep") is None:
                return
            attempt(confirm, "regenerate-confirm")
        finally:
            # A late worker must find no queued request after the lock is released.
            job.unlink(missing_ok=True)


def input_text(tree: dict[str, Any], key: str) -> str:
    input_node = find_key(tree, key)
    if input_node is None:
        return ""
    input_path = input_node.get("path")
    if isinstance(input_path, str) and input_path:
        prefix = f"{input_path}/"
        for el in elements_list(tree):
            path = el.get("path")
            if isinstance(path, str) and path.startswith(prefix) and el.get("role") == "textbox":
                text = el.get("text")
                if isinstance(text, str):
                    return text
    text = input_node.get("text")
    return text if isinstance(text, str) else ""


def search_input_text(tree: dict[str, Any]) -> str:
    return input_text(tree, "search")


def find_project_id_in_tree(tree: dict[str, Any]) -> str | None:
    for el in elements_list(tree):
        key = el.get("key")
        if isinstance(key, str) and key.startswith("nav-project-"):
            return key[len("nav-project-"):]
    return None


def find_manual_tick_in_tree(tree: dict[str, Any]) -> dict[str, Any] | None:
    for el in elements_list(tree):
        key = el.get("key")
        if isinstance(key, str) and key.startswith("ttick-manual/"):
            return el
    return None


def parse_open_task_count(tree: dict[str, Any]) -> int | None:
    el = find_key(tree, "tasks-counts")
    if el is None:
        return None
    m = re.search(r"(\d+)\s+open\b", element_text(el))
    return int(m.group(1)) if m else None


def task_tick_is_done(tick: dict[str, Any]) -> bool:
    if tick.get("checked") is True:
        return True
    label = tick.get("label") or ""
    if "mark not done" in label.lower() or "uncheck" in label.lower():
        return True
    return False


def check_mcp_stdio(exe: str, tmp_root: Path, deadline_at: float) -> dict[str, Any]:
    step = "17_mcp_stdio"
    phase = "isolation"

    def remaining():
        seconds = deadline_at - time.monotonic()
        if seconds <= 0:
            raise TimeoutError
        return seconds

    try:
        root = tmp_root.resolve(strict=True) / "mcp-stdio"
        root.mkdir()
        env = build_env(root)
        command = [exe, "--mcp", "--data-dir", env["SIDENOTE_DATA_DIR"],
                   "--meetings-dir", env["SIDENOTE_HEX_DIR"], "--peers-dir", env["SIDENOTE_PEERS_DIR"]]
        client = runpy.run_path(str(SUITE_DIR.parent / "mcp-smoke.py"))["stdio_client"]
        remaining()
        errors = root / "stderr.log"
        with errors.open("wb") as stderr:
            proc = subprocess.Popen(
                command, cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=stderr, text=True, encoding="utf-8",
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )
        reader = None
        try:
            send, replies, reader = client(proc, [], remaining)
            phase = "initialize"
            version = "2025-11-25"
            info = send({"jsonrpc": "2.0", "id": 1, "method": phase, "params": {
                "protocolVersion": version, "capabilities": {},
                "clientInfo": {"name": "routine-qa", "version": "1"},
            }})
            server = info.get("serverInfo")
            if (info.get("protocolVersion") != version or not isinstance(info.get("capabilities"), dict)
                    or not isinstance(server, dict) or not all(isinstance(server.get(k), str) for k in ("name", "version"))):
                raise ValueError("invalid initialization")
            send({"jsonrpc": "2.0", "method": "notifications/initialized"}, reply=False)
            phase = "tools/list"
            tools = send({"jsonrpc": "2.0", "id": 2, "method": phase, "params": {}}).get("tools")
            if not isinstance(tools, list) or not tools:
                raise ValueError("empty or invalid tool list")
            if any(not isinstance(tool, dict) or not isinstance(tool.get("name"), str) for tool in tools):
                raise ValueError("invalid tool entry")
            if not any(tool["name"] == "list_meetings" for tool in tools):
                raise ValueError("missing list_meetings")
            phase = "tools/call"
            result = send({"jsonrpc": "2.0", "id": 3, "method": phase,
                           "params": {"name": "list_meetings", "arguments": {}}})
            if (result.get("isError", False) is not False or not isinstance(result.get("content"), list)
                    or not result["content"] or result["structuredContent"]["data"]["items"] != []):
                raise ValueError("list_meetings failed or isolated profile was not empty")
            phase = "shutdown"
            proc.stdin.close()
            if proc.wait(timeout=remaining()) != 0 or replies.get(timeout=remaining()) is not None:
                raise ValueError("unclean MCP exit or unexpected stdout")
            return {"status": "passed", "tools": len(tools), "read": "list_meetings"}
        except (OSError, ValueError):
            with contextlib.suppress(subprocess.TimeoutExpired):
                proc.wait(timeout=1)
            if (phase == "initialize" and proc.poll() == 2
                    and "External MCP is unavailable in Sidenote Stable." in errors.read_text("utf-8", "replace")):
                return {"status": "unavailable", "reason": "Stable builds turn external MCP off"}
            raise
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=3)
            if reader is not None:
                reader.join(timeout=1)
            with contextlib.suppress(OSError):
                proc.stdin.close()
            if reader is None or not reader.is_alive():
                proc.stdout.close()
    except (TimeoutError, subprocess.TimeoutExpired, queue.Empty) as error:
        raise QaFailure(step, f"MCP {phase} timed out", code=124) from error
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise QaFailure(step, f"MCP {phase} failed: {error}") from error


def check_serve(exe: str, tmp_root: Path, env: dict[str, str], deadline: float) -> dict[str, Any]:
    root = tmp_root / "serve"
    data = root / "data"
    meetings = root / "meetings"
    peers = root / "peers"
    credentials = root / "credentials"
    root.mkdir(parents=True, exist_ok=True)
    root.chmod(0o700)
    for directory in (data, meetings, peers, credentials):
        directory.mkdir(parents=True, exist_ok=True)
        directory.chmod(0o700)
    key_path = credentials / "sidenote-key"
    if not key_path.exists():
        key_path.write_bytes(os.urandom(32))
    key_path.chmod(0o600)
    serve_env = dict(env)
    serve_env["CREDENTIALS_DIRECTORY"] = str(credentials)
    log_path = tmp_root / "artifacts" / "serve.log"
    log_path.parent.mkdir(parents=True, exist_ok=True)
    cmd = [
        exe,
        "--data-dir", str(data),
        "--meetings-dir", str(meetings),
        "--peers-dir", str(peers),
        "--device-role", "server",
        "serve",
        "--mcp-port", "0",
    ]
    result: dict[str, Any] = {"status": "failed", "log": str(log_path)}
    proc: subprocess.Popen[Any] | None = None

    def log_tail() -> str:
        try:
            output = log_path.read_text(encoding="utf-8", errors="replace") if log_path.is_file() else ""
        except OSError as exc:
            return f"<unreadable: {exc}>"
        return " ".join(output.strip().split())[-500:] or "<empty>"

    try:
        with log_path.open("w", encoding="utf-8") as log:
            proc = subprocess.Popen(
                cmd,
                env=serve_env,
                cwd=str(ROOT),
                stdout=log,
                stderr=subprocess.STDOUT,
                start_new_session=(os.name != "nt"),
            )
            endpoint_path = data / "local" / "mcp" / "endpoint.json"
            deadline_at = time.monotonic() + deadline
            while time.monotonic() < deadline_at and not endpoint_path.is_file() and proc.poll() is None:
                time.sleep(0.1)
            if not endpoint_path.is_file():
                output = log_path.read_text(encoding="utf-8", errors="replace") if log_path.is_file() else ""
                exit_code = proc.poll()
                if exit_code is not None and "unavailable in Sidenote Stable" in output:
                    result.update(status="skipped", reason="serve is gated out of this Stable binary")
                else:
                    tail = " ".join(output.strip().split())[-500:] or "<empty>"
                    if exit_code is None:
                        detail = f"serve endpoint did not start within {deadline:.1f}s (process still running, exit code none)"
                    else:
                        detail = f"serve process exited with code {exit_code} before writing its endpoint"
                    result.update(status="failed", reason=f"{detail}; stderr tail: {tail}")
                return result
            endpoint = json.loads(endpoint_path.read_text(encoding="utf-8"))
            address = endpoint.get("address", "")
            if not address.startswith("127.0.0.1:"):
                result.update(status="failed", reason=f"MCP endpoint is not loopback-only: {address!r}")
                return result
            port = int(address.rsplit(":", 1)[1])
            response_status = None
            while time.monotonic() < deadline_at:
                try:
                    remaining = deadline_at - time.monotonic()
                    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=max(0.1, min(1.0, remaining)))
                    connection.request("POST", "/mcp", body="{}", headers={"Content-Type": "application/json"})
                    response_status = connection.getresponse().status
                    connection.close()
                    break
                except OSError:
                    time.sleep(min(0.1, max(0.0, deadline_at - time.monotonic())))
            if response_status != 401:
                exit_code = proc.poll()
                result.update(
                    status="failed",
                    reason=f"unauthenticated MCP request returned {response_status}, expected 401; process exit {exit_code}; stderr tail: {log_tail()}",
                )
                return result
            result.update(status="passed", reason=f"loopback endpoint {address} rejects unauthenticated requests with 401")
            return result
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        exit_code = proc.poll() if proc is not None else None
        tail = log_tail()
        result.update(status="failed", reason=f"serve check could not run (process exit {exit_code}): {exc}; stderr tail: {tail}")
        return result
    finally:
        if proc is not None and proc.poll() is None:
            kill_process_tree(proc)


def x11_tool(cmd: list[str], env: dict[str, str], timeout: float = 4.0) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        cmd,
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=timeout,
        check=False,
    )


def require_x11_tool(result: subprocess.CompletedProcess[str], step: str, what: str) -> str:
    if result.returncode != 0:
        raise QaFailure(step, f"{what} failed: {result.stderr.strip() or result.stdout.strip()}")
    return result.stdout


def desktop_window_id(proc: subprocess.Popen[str], env: dict[str, str], step: str, deadline_at: float) -> str:
    deadline = min(time.monotonic() + 12.0, deadline_at)
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise QaFailure(step, f"desktop process exited before a window appeared (code {proc.returncode})", code=1)
        x11_timeout = max(0.1, min(2.0, deadline - time.monotonic()))
        candidates: list[str] = []
        for args in (
            ["xdotool", "search", "--pid", str(proc.pid)],
            ["xdotool", "search", "--onlyvisible", "--name", "Sidenote"],
            ["xdotool", "search", "--onlyvisible", "--class", "sidenote"],
        ):
            result = x11_tool(args, env, timeout=x11_timeout)
            if result.returncode == 0:
                candidates.extend(result.stdout.split())
        for candidate in dict.fromkeys(candidates):
            name = x11_tool(["xdotool", "getwindowname", candidate], env, timeout=x11_timeout)
            if name.returncode == 0 and "sidenote" in name.stdout.lower():
                return candidate
        if candidates:
            return candidates[-1]
        time.sleep(min(0.2, max(0.0, deadline - time.monotonic())))
    raise QaFailure(step, "desktop window did not appear within the remaining deadline budget", code=124)


def activate_desktop_window(window_id: str, env: dict[str, str], step: str) -> None:
    result = x11_tool(["xdotool", "windowfocus", "--sync", window_id], env, timeout=2)
    if result.returncode != 0:
        raise QaFailure(step, f"xdotool windowfocus --sync failed: {result.stderr.strip() or result.stdout.strip()}")
    time.sleep(0.15)


class InspectClient:
    """Small newline-delimited JSON-RPC client for Rune's live inspect socket."""

    def __init__(self, sock: socket.socket) -> None:
        self.sock = sock
        self.reader = sock.makefile("r", encoding="utf-8", newline="\n")
        self.next_id = 0

    def close(self) -> None:
        try:
            self.reader.close()
        except OSError:
            pass
        try:
            self.sock.close()
        except OSError:
            pass

    def call(self, method: str, params: dict[str, Any] | None = None, timeout: float = 5.0) -> dict[str, Any]:
        self.next_id += 1
        request_id = self.next_id
        payload: dict[str, Any] = {"jsonrpc": "2.0", "id": request_id, "method": method}
        if params is not None:
            payload["params"] = params
        self.sock.settimeout(timeout)
        self.sock.sendall((json.dumps(payload, separators=(",", ":")) + "\n").encode("utf-8"))
        while True:
            line = self.reader.readline()
            if not line:
                raise RuntimeError(f"inspect socket closed while waiting for {method}")
            try:
                response = json.loads(line)
            except json.JSONDecodeError as exc:
                raise RuntimeError(f"inspect socket returned invalid JSON for {method}: {exc}") from exc
            if response.get("id") != request_id:
                continue
            if "error" in response:
                error = response["error"]
                message = error.get("message", error) if isinstance(error, dict) else error
                raise RuntimeError(f"inspect {method} failed: {message}")
            result = response.get("result")
            return result if isinstance(result, dict) else {}

    def tree(self, timeout: float = 5.0) -> tuple[dict[str, Any], dict[str, Any]]:
        result = self.call("tree", timeout=timeout)
        tree = result.get("tree")
        if not isinstance(tree, dict):
            raise RuntimeError("inspect tree response did not contain a tree object")
        return result, tree

    def wait(self, params: dict[str, Any], timeout: float = 3.0) -> dict[str, Any]:
        return self.call("wait", params, timeout=timeout)


def connect_inspect(path: Path, proc: subprocess.Popen[str], step: str, deadline_at: float) -> InspectClient:
    deadline = min(time.monotonic() + 12.0, deadline_at)
    last_error = "not attempted"
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise QaFailure(step, f"desktop process exited before inspect socket connected (code {proc.returncode})", code=1)
        try:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            sock.settimeout(max(0.1, min(2.0, deadline - time.monotonic())))
            sock.connect(str(path))
            client = InspectClient(sock)
            hello = client.call("hello", timeout=max(0.1, min(3.0, deadline - time.monotonic())))
            if hello.get("protocol") != "rune-inspect":
                client.close()
                raise QaFailure(step, f"unexpected inspect protocol {hello.get('protocol')!r}")
            return client
        except (OSError, RuntimeError) as exc:
            last_error = str(exc)
            try:
                sock.close()  # type: ignore[possibly-undefined]
            except Exception:
                pass
            time.sleep(min(0.15, max(0.0, deadline - time.monotonic())))
    raise QaFailure(step, f"inspect socket did not become ready within the remaining deadline budget: {last_error}", code=124)


def reconnect_inspect_client(client: InspectClient | None, connect: Callable[[], InspectClient]) -> InspectClient:
    if client is not None:
        client.close()
    return connect()


def tree_key_is_focused(tree: dict[str, Any], key: str) -> bool:
    entry = find_key(tree, key)
    if entry and entry.get("focused") is True and is_live_element(entry):
        return True
    nested = f"/{key}/"
    return any(
        el.get("focused") is True
        and is_live_element(el)
        and nested in str(el.get("path") or "")
        for el in elements_list(tree)
    )


def validate_live_tree(tree: dict[str, Any], keys: tuple[str, ...], texts: tuple[str, ...]) -> str | None:
    for key in keys:
        entry = find_key(tree, key)
        if entry is None or not is_live_element(entry):
            return f"missing live element {key!r}"
    rendered = all_text(tree)
    for text in texts:
        if text not in rendered:
            return f"missing text {text!r}"
    return None


def window_geometry(env: dict[str, str], window_id: str, timeout: float = 2.0) -> dict[str, int]:
    result = x11_tool(["xdotool", "getwindowgeometry", "--shell", window_id], env, timeout=timeout)
    if result.returncode != 0:
        return {}
    out: dict[str, int] = {}
    for line in result.stdout.splitlines():
        if "=" in line:
            key, value = line.split("=", 1)
            try:
                out[key] = int(value)
            except ValueError:
                pass
    return out


def run_desktop_pass(exe: str, tmp_root: Path, env: dict[str, str], deadline_at: float) -> dict[str, Any]:
    step = "16_desktop_live"
    if not env.get("DISPLAY"):
        raise QaFailure(step, "the mandatory live desktop pass needs DISPLAY; invoke the full suite through xvfb-run -a")
    for tool in ("xdotool", "scrot"):
        if shutil.which(tool, path=env.get("PATH")) is None:
            raise QaFailure(step, f"the mandatory live desktop pass needs {tool} on PATH")
    artifacts_dir = tmp_root / "artifacts"
    artifacts_dir.mkdir(parents=True, exist_ok=True)
    socket_path = tmp_root / "inspect.sock"
    cmd = [
        exe,
        "--data-dir", str(tmp_root / "data"),
        "--meetings-dir", str(tmp_root / "meetings"),
        "--peers-dir", str(tmp_root / "peers"),
        "--inspect-socket", str(socket_path),
    ]
    proc: subprocess.Popen[str] | None = None
    client: InspectClient | None = None
    capture_logs: list[Path] = []
    captures = 0
    failed_attempts: list[dict[str, str]] = []
    if time.monotonic() >= deadline_at:
        raise QaFailure(step, "total deadline exceeded before live desktop launch", code=124)
    process_log_path = artifacts_dir / "desktop-process.log"
    process_log = process_log_path.open("w", encoding="utf-8")

    def write_status(message: str) -> None:
        process_log.write(message + "\n")
        process_log.flush()

    try:
        proc = subprocess.Popen(
            cmd,
            env=env,
            cwd=str(ROOT),
            stdout=process_log,
            stderr=subprocess.STDOUT,
            text=True,
            start_new_session=(os.name != "nt"),
        )
        window_id = desktop_window_id(proc, env, step, deadline_at)
        client = connect_inspect(socket_path, proc, step, deadline_at)

        def guard() -> None:
            if time.monotonic() >= deadline_at:
                raise QaFailure(step, "total deadline exceeded during live desktop pass", code=124)
            if proc is None or proc.poll() is not None:
                raise QaFailure(step, f"desktop process exited during live pass (code {proc.returncode if proc else 'unknown'})")

        def budget(seconds: float) -> float:
            remaining = deadline_at - time.monotonic()
            if remaining <= 0:
                raise QaFailure(step, "total deadline exceeded during live desktop pass", code=124)
            return max(0.1, min(seconds, remaining))

        class InspectTransportError(Exception):
            pass

        def reconnect_inspect() -> str | None:
            nonlocal client
            try:
                client = reconnect_inspect_client(
                    client,
                    lambda: connect_inspect(socket_path, proc, step, deadline_at),
                )
            except QaFailure as exc:
                client = None
                return f"inspect transport failure: inspect reconnect failed: {exc.reason}"
            return None

        def transport_error_detail(where: str, exc: BaseException) -> str:
            reconnect_error = reconnect_inspect()
            detail = f"inspect transport failure during {where}: {exc}"
            if reconnect_error is not None:
                detail += f"; {reconnect_error}"
            return detail

        def inspect_tree() -> tuple[dict[str, Any], dict[str, Any]]:
            guard()
            if client is None:
                reconnect_error = reconnect_inspect()
                if reconnect_error is not None:
                    raise InspectTransportError(reconnect_error)
            try:
                return client.tree(timeout=budget(5.0)) if client else ({}, {})
            except OSError as exc:
                raise InspectTransportError(transport_error_detail("inspect tree query", exc)) from exc
            except RuntimeError as exc:
                if "inspect socket closed" in str(exc) or "invalid JSON" in str(exc):
                    raise InspectTransportError(transport_error_detail("inspect tree query", exc)) from exc
                raise QaFailure(step, f"inspect tree query failed: {exc}") from exc

        def pause(seconds: float) -> None:
            remaining = deadline_at - time.monotonic()
            if remaining <= 0:
                raise QaFailure(step, "total deadline exceeded during live desktop pass", code=124)
            time.sleep(min(seconds, remaining))

        def activate() -> None:
            guard()
            raise_result = x11_tool(["xdotool", "windowraise", window_id], env, timeout=budget(2.0))
            if raise_result.returncode != 0:
                raise QaFailure(step, f"xdotool windowraise failed: {raise_result.stderr.strip() or raise_result.stdout.strip()}")
            focus_result = x11_tool(["xdotool", "windowfocus", "--sync", window_id], env, timeout=budget(3.0))
            if focus_result.returncode != 0:
                raise QaFailure(step, f"xdotool windowfocus --sync failed: {focus_result.stderr.strip() or focus_result.stdout.strip()}")
            pause(0.12)

        def key(keys: str) -> None:
            guard()
            result = x11_tool(["xdotool", "key", "--window", window_id, keys], env, timeout=budget(2.0))
            require_x11_tool(result, step, f"xdotool key {keys}")
            pause(0.16)

        def type_text(text: str) -> None:
            guard()
            result = x11_tool(["xdotool", "type", "--window", window_id, "--delay", "12", text], env, timeout=budget(max(3.0, len(text) * 0.03 + 2.0)))
            require_x11_tool(result, step, "xdotool type")
            pause(0.2)

        def capture(name: str, evidence: dict[str, Any], tree: dict[str, Any], tree_meta: dict[str, Any], failed: bool = False) -> Path:
            nonlocal captures
            guard()
            artifact_name = f"{name}_FAILED" if failed else name
            png = artifacts_dir / f"{artifact_name}.png"
            artifacts = {
                "screenshot": str(png),
                "tree": str(png.with_suffix(".json")),
                "log": str(png.with_suffix(".log")),
            }
            result = x11_tool(["scrot", "-z", "-o", "-w", window_id, str(png)], env, timeout=budget(6.0))
            png.with_suffix(".kind").write_text("desktop\n", encoding="utf-8")
            log = png.with_suffix(".log")
            log.write_text(f"desktop action: {evidence.get('action', 'capture')}\nscrot stderr: {result.stderr}", encoding="utf-8")
            capture_logs.append(log)

            def write_metadata(capture_error: str | None = None, *, validation_complete: bool = False) -> None:
                validation_error = capture_error or evidence.get("validation_error")
                failed_attempt = failed or capture_error is not None or validation_error is not None or not validation_complete
                if validation_error is None and not validation_complete:
                    validation_error = "capture validation incomplete"
                capture_evidence = dict(evidence)
                if validation_error:
                    capture_evidence["validation_error"] = validation_error
                payload = {
                    "capture": {
                        "kind": "desktop",
                        "method": "scrot -w X11-window-id",
                        "window_id": window_id,
                        "display": env.get("DISPLAY"),
                        "failed_attempt": failed_attempt,
                        **capture_evidence,
                    },
                    "inspect": tree_meta,
                    "tree": tree,
                }
                png.with_suffix(".json").write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
                validation = {
                    "step": artifact_name,
                    "failed_attempt": failed_attempt,
                    "reason": validation_error,
                }
                png.with_suffix(".validation").write_text(json.dumps(validation, indent=2) + "\n", encoding="utf-8")

            write_metadata()
            if result.returncode != 0:
                reason = f"scrot window capture failed: {result.stderr.strip() or result.stdout.strip()}"
                write_metadata(reason)
                raise QaFailure(artifact_name, reason, artifacts=artifacts)
            if not png.is_file() or png.stat().st_size == 0:
                reason = "scrot did not write a desktop PNG"
                write_metadata(reason)
                raise QaFailure(artifact_name, reason, artifacts=artifacts)
            try:
                variance = png_pixel_variance(png)
            except ValueError as exc:
                reason = f"desktop PNG could not be decoded: {exc}"
                write_metadata(reason)
                raise QaFailure(artifact_name, reason, artifacts=artifacts) from exc
            if variance < 0.5:
                reason = f"desktop PNG is blank or nearly blank (pixel variance {variance:.3f})"
                write_metadata(reason)
                raise QaFailure(artifact_name, reason, artifacts=artifacts)
            png.with_suffix(".variance").write_text(f"{variance:.6f}\n", encoding="utf-8")
            write_metadata(validation_complete=True)
            if not failed:
                captures += 1
            return png

        def record_failed(name: str, reason: str, evidence: dict[str, Any]) -> None:
            tree_meta, tree = inspect_tree()
            capture(name, evidence, tree, tree_meta, failed=True)
            failed_attempts.append({"step": name, "reason": reason})
            write_status(f"desktop failed attempt {name}: {reason}")

        def wait_for_destination(params: dict[str, Any]) -> str | None:
            guard()
            if client is None:
                reconnect_error = reconnect_inspect()
                if reconnect_error is not None:
                    return reconnect_error
            server_wait = budget(2.0)
            try:
                client.wait(  # type: ignore[union-attr]
                    {**params, "idle": True, "timeout": server_wait},
                    timeout=budget(server_wait + 2.0),
                )
            except OSError as exc:
                return transport_error_detail("destination wait", exc)
            except RuntimeError as exc:
                if "inspect socket closed" in str(exc) or "invalid JSON" in str(exc):
                    return transport_error_detail("destination wait", exc)
            return None

        def validate_destination(keys: tuple[str, ...], texts: tuple[str, ...]) -> tuple[str | None, dict[str, Any], dict[str, Any]]:
            wait_error = None
            if keys:
                wait_error = wait_for_destination({"key": keys[0]})
            elif texts:
                wait_error = wait_for_destination({"text": texts[0]})
            try:
                tree_meta, tree = inspect_tree()
            except InspectTransportError as exc:
                return wait_error or str(exc), {}, {}
            return wait_error or validate_live_tree(tree, keys, texts), tree_meta, tree

        def open_confirmed_palette() -> tuple[str | None, dict[str, Any], dict[str, Any]]:
            activate()
            key("ctrl+k")
            deadline = min(time.monotonic() + 2.0, deadline_at)
            tree_meta: dict[str, Any] = {}
            tree: dict[str, Any] = {}
            while time.monotonic() < deadline:
                try:
                    tree_meta, tree = inspect_tree()
                except InspectTransportError as exc:
                    return str(exc), tree_meta, tree
                if tree_key_is_focused(tree, "finder-input"):
                    return None, tree_meta, tree
                pause(0.1)
            return "Ctrl+K did not focus finder-input", tree_meta, tree

        def navigate(name: str, query: str, keys: tuple[str, ...], texts: tuple[str, ...] = ()) -> bool:
            evidence = {"action": "command-palette navigation", "query": query, "input": "xdotool"}
            tree_meta: dict[str, Any] = {}
            tree: dict[str, Any] = {}
            for attempt in (1, 2):
                try:
                    focus_error, palette_meta, palette_tree = open_confirmed_palette()
                    tree_meta, tree = palette_meta, palette_tree
                    if focus_error is None:
                        type_text(query)
                        pause(0.2)
                        inspect_meta, palette_tree = inspect_tree()
                        tree_meta, tree = inspect_meta, palette_tree
                        row_index = finder_row_choice(palette_tree, query)
                        if row_index is None:
                            reason = f"command palette has no row matching {query!r}"
                            key("Escape")
                        else:
                            for _ in range(row_index):
                                key("Down")
                            key("Return")
                            pause(0.55)
                            reason, tree_meta, tree = validate_destination(keys, texts)
                            if reason is None:
                                evidence["attempt"] = attempt
                                evidence["finder_row"] = row_index
                                evidence.pop("validation_error", None)
                                capture(name, evidence, tree, tree_meta)
                                return True
                    else:
                        reason = focus_error
                except InspectTransportError as exc:
                    reason = str(exc)
                evidence["attempt"] = attempt
                evidence["validation_error"] = reason or "unknown validation failure"
                if isinstance(reason, str) and reason.startswith("inspect transport failure"):
                    break
            capture(name, evidence, tree, tree_meta, failed=True)
            failed_attempts.append({"step": name, "reason": evidence["validation_error"]})
            write_status(f"desktop failed attempt {name}: {evidence['validation_error']}")
            return False

        # Fit the window comfortably inside the 1920x1200 Xvfb screen requested in the README.
        try:
            client.call("window.resize", {"width": 1600, "height": 1000, "awaitFrame": True, "timeout": budget(3.0)}, timeout=budget(5.0))
        except RuntimeError as exc:
            raise QaFailure(step, f"could not resize desktop window to 1600x1000: {exc}") from exc
        pause(0.4)
        geometry = window_geometry(env, window_id, timeout=budget(2.0))
        if geometry.get("WIDTH", 0) < 1500 or geometry.get("HEIGHT", 0) < 900:
            raise QaFailure(step, f"desktop window did not resize as requested: {geometry}")

        reason, tree_meta, tree = validate_destination(("home-greeting",), ())
        if reason is None:
            capture("dx_startup_home", {"action": "launch real desktop window", "validation": "home-greeting"}, tree, tree_meta)
        else:
            capture("dx_startup_home", {"action": "launch real desktop window", "validation_error": reason}, tree, tree_meta, failed=True)
            failed_attempts.append({"step": "dx_startup_home", "reason": reason})

        # Capture the palette only after the accessibility tree confirms its input has focus.
        focus_error, palette_meta, palette_tree = open_confirmed_palette()
        if focus_error is None:
            capture("dx_palette_open", {"action": "open command palette", "validation": "focused finder-input", "input": "xdotool"}, palette_tree, palette_meta)
            type_text("Every meeting")
            key("Return")
            pause(0.55)
            reason, tree_meta, tree = validate_destination(("meetings-title-row",), ("Notes",))
            if reason is None:
                capture("dx_notes_list", {"action": "command-palette navigation", "query": "Every meeting", "input": "xdotool"}, tree, tree_meta)
            else:
                capture("dx_notes_list", {"action": "command-palette navigation", "query": "Every meeting", "input": "xdotool", "validation_error": reason}, tree, tree_meta, failed=True)
                failed_attempts.append({"step": "dx_notes_list", "reason": reason})
        else:
            capture("dx_palette_open", {"action": "open command palette", "input": "xdotool", "validation_error": focus_error}, palette_tree, palette_meta, failed=True)
            failed_attempts.append({"step": "dx_palette_open", "reason": focus_error})

        navigate("dx_meeting_detail", "Design sync", ("meeting-view",), ("Design sync",))
        navigate("dx_project_filter", PROJECT_NAME, ("meetings-filter",), ("1 of 5", "Design sync"))
        navigate("dx_tasks_page", "Tasks from your meetings", ("tasks-pane",))
        navigate("dx_people_page", "Our team and external contacts", ("people-pane",))
        navigate("dx_companies_page", "Companies", ("companies-title",), ("Companies",))
        navigate("dx_memory_page", "What your meetings taught it", ("memory-pane",))
        navigate("dx_settings_general", "Recording, models and this app", ("settings-title",))
        status = "passed" if not failed_attempts else "completed_with_failed_attempts"
        return {"status": status, "captures": captures, "window_id": window_id, "failed_attempts": failed_attempts}
    except (subprocess.TimeoutExpired, OSError) as exc:
        raise QaFailure(step, f"live desktop pass could not run: {exc}") from exc
    finally:
        if client is not None:
            client.close()
        if proc is not None and proc.poll() is None:
            kill_process_tree(proc)
        process_log.close()
        output = process_log_path.read_text(encoding="utf-8", errors="replace") if process_log_path.is_file() else ""
        for log in capture_logs:
            with log.open("a", encoding="utf-8") as handle:
                handle.write("\n--- desktop stdout/stderr ---\n")
                handle.write(output)
        if output:
            log_error = check_logs(output)
            if log_error and sys.exc_info()[0] is None:
                raise QaFailure(step, f"desktop process {log_error}")

def verify_scene_tooling(exe: str, env: dict[str, str]) -> None:
    try:
        result = subprocess.run(
            [exe, "--list-scenes"],
            env=env,
            cwd=str(ROOT),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            timeout=15,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        raise QaFailure("00_tooling_preflight", "--list-scenes timed out; build with --features dev,rune/tooling", code=124) from exc
    except OSError as exc:
        raise QaFailure("00_tooling_preflight", f"could not launch --list-scenes: {exc}") from exc
    output = result.stdout + result.stderr
    if result.returncode != 0:
        raise QaFailure("00_tooling_preflight", f"--list-scenes exited {result.returncode}: {output.strip()[:240]}", code=result.returncode)
    if "settings-general" not in result.stdout:
        raise QaFailure("00_tooling_preflight", "--list-scenes did not list settings-general; build with --features dev,rune/tooling")


def cleanup_tmp_workspace(tmp_root: Path, ok: bool, keep: bool) -> None:
    if not keep and ok:
        shutil.rmtree(tmp_root, ignore_errors=True)


def suite_result_ok(coverage: dict[str, Any], gallery_error: str | None, gallery_validation_failures: list[dict[str, str]]) -> bool:
    return gallery_error is None and not gallery_validation_failures and not coverage.get("failures")


def desktop_validation_failures(desktop_result: dict[str, Any], tmp_root: Path) -> list[QaFailure]:
    failures = []
    for attempt in desktop_result.get("failed_attempts", []):
        attempt_step = str(attempt.get("step", "16_desktop_live"))
        base = tmp_root / "artifacts" / f"{attempt_step}_FAILED"
        failures.append(
            QaFailure(
                attempt_step,
                str(attempt.get("reason", "desktop destination validation failed")),
                artifacts={
                    "screenshot": str(base.with_suffix(".png")),
                    "tree": str(base.with_suffix(".json")),
                    "log": str(base.with_suffix(".log")),
                },
            )
        )
    return failures


def run_platform_checks(exe, tmp_root, env, total_deadline_at, coverage, done, record_failure):
    if sys.platform == "win32":
        for name, step, reason in (
            ("serve", "15_serve_loopback", "MCP HTTP loopback is Linux-only"),
            ("desktop", "16_desktop_live", "live desktop requires X11, xdotool and scrot"),
        ):
            coverage[name] = {"status": "unavailable", "reason": reason}
            coverage.setdefault("unavailable", []).append(step)
            print(f"{step}: not available here ({reason})", file=sys.stderr)
        return

    try:
        serve_remaining = total_deadline_at - time.monotonic()
        if serve_remaining <= 0:
            raise QaFailure("15_serve_loopback", "total deadline exceeded before serve loopback check", code=124)
        coverage["serve"] = check_serve(exe, tmp_root, env, deadline=min(12.0, serve_remaining))
        if coverage["serve"]["status"] == "failed":
            raise QaFailure("15_serve_loopback", coverage["serve"].get("reason", "serve loopback check failed"), artifacts={"log": coverage["serve"].get("log", "")})
        done("15_serve_loopback")
    except QaFailure as fail:
        record_failure(fail)

    try:
        if time.monotonic() >= total_deadline_at:
            raise QaFailure("16_desktop_live", "total deadline exceeded before live desktop pass", code=124)
        coverage["desktop"] = run_desktop_pass(exe, tmp_root, env, total_deadline_at)
        failed_attempts = coverage["desktop"].get("failed_attempts", [])
        if failed_attempts:
            for failure in desktop_validation_failures(coverage["desktop"], tmp_root):
                record_failure(failure)
        else:
            done("16_desktop_live")
    except QaFailure as fail:
        record_failure(fail)


def suite_summary(ok: bool, unavailable: list[str]) -> str:
    verdict = "passed" if ok else "failed"
    if unavailable:
        return f"{verdict}, {len(unavailable)} unavailable on Windows: {', '.join(unavailable)}"
    return verdict


def run_suite(args: argparse.Namespace) -> dict[str, Any]:
    started = time.monotonic()
    total_deadline_at = started + args.deadline
    tmp_root = Path(tempfile.mkdtemp(prefix="sidenote-qa-routine-"))
    env = build_env(tmp_root)
    data_dir = tmp_root / "data"
    meetings_dir = tmp_root / "meetings"
    completed_steps: list[str] = []
    coverage: dict[str, Any] = {
        "settings_pages": [],
        "settings_pages_not_reachable": [],
        "fixture_scene_renders": 0,
        "serve": {"status": "not-run"},
    }

    def done(name: str) -> None:
        completed_steps.append(name)

    def mark_failed_artifacts(step: str, artifacts: dict[str, str], reason: str, code: int) -> dict[str, str]:
        marked = dict(artifacts)
        artifacts_dir = tmp_root / "artifacts"
        artifacts_dir.mkdir(parents=True, exist_ok=True)
        payload = {"step": step, "failed_attempt": True, "reason": reason, "code": code}
        screenshot_raw = artifacts.get("screenshot")
        png = Path(screenshot_raw) if screenshot_raw else artifacts_dir / f"{step}.png"
        if png.parent != artifacts_dir:
            validation_path = artifacts_dir / f"{step}_FAILED.validation"
            validation_path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
            marked["validation"] = str(validation_path)
            return marked

        failed_png = png if png.stem.endswith("_FAILED") else png.with_name(f"{png.stem}_FAILED.png")
        try:
            if png.exists() and png != failed_png:
                if failed_png.exists():
                    failed_png.unlink()
                png.rename(failed_png)
            for suffix in (".json", ".log", ".kind", ".variance", ".validation"):
                source = png.with_suffix(suffix)
                target = failed_png.with_suffix(suffix)
                if source.exists() and source != target:
                    if target.exists():
                        target.unlink()
                    source.rename(target)
        except OSError:
            pass
        validation_path = failed_png.with_suffix(".validation")
        validation_path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
        marked["validation"] = str(validation_path)
        for kind, raw in artifacts.items():
            path = Path(raw)
            if path == png:
                marked[kind] = str(failed_png)
            elif path.parent == png.parent and path.stem == png.stem:
                marked[kind] = str(failed_png.with_suffix(path.suffix))
        return marked

    def record_failure(fail: QaFailure) -> None:
        artifacts = mark_failed_artifacts(fail.step, fail.artifacts, fail.reason, fail.code)
        entry = {
            "step": fail.step,
            "reason": fail.reason,
            "code": fail.code,
            "artifacts": artifacts,
        }
        failures = coverage.setdefault("failures", [])
        if not any(item.get("step") == fail.step for item in failures):
            failures.append(entry)
        if fail.step == "13_company_restart":
            diagnosis_proven = False
            tree_raw = artifacts.get("tree")
            orgs_path = data_dir / "organizations.json"
            try:
                journal = orgs_path.read_text(encoding="utf-8") if orgs_path.is_file() else ""
                rendered = all_text(load_tree(Path(tree_raw))) if tree_raw and Path(tree_raw).is_file() else ""
                diagnosis_proven = (
                    "13_company_add" in completed_steps
                    and "QA Org" in journal
                    and "No companies yet" in rendered
                    and "QA Org" not in rendered
                )
            except (OSError, json.JSONDecodeError):
                diagnosis_proven = False
            if diagnosis_proven:
                coverage.setdefault("findings", []).append(
                    {
                        "area": "people",
                        "severity": "bug",
                        "summary": "Company created in the UI does not reappear after restart",
                        "detail": "QA Org was created, appeared as a visible row, and was written to the isolated organizations.json journal, but the restarted UI showed the empty companies list.",
                        "evidence": artifacts.get("screenshot", ""),
                        "repro": "In one isolated data dir: People -> External -> All companies -> Add company; enter QA Org and qa.example; save. Restart the app in the same data dir, return to All companies, and observe 'No companies yet'.",
                    }
                )

    def dynamic_step(
        step: str,
        events: list[dict[str, Any]],
        expect_keys: tuple[str, ...] = (),
        expect_text: tuple[str, ...] = (),
        absent_keys: tuple[str, ...] = (),
        *,
        theme: str = "dark",
        scene: str | None = None,
        validate: Callable[[dict[str, Any], dict[str, str]], None] | None = None,
        workspace: tuple[Path, dict[str, str]] | None = None,
    ) -> dict[str, Any] | None:
        profile, step_env = workspace or (tmp_root, env)
        try:
            script = write_script(tmp_root, step, events)
            tree, artifacts, _ = run_step(
                step=step,
                exe=args.exe,
                tmp_root=profile,
                env=step_env,
                artifacts_dir=tmp_root / "artifacts",
                script_path=script,
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
                theme=theme,
                scene=scene,
            )
            for key in expect_keys:
                if find_key(tree, key) is None:
                    raise QaFailure(step, f"missing expected element {key!r}", artifacts=artifacts)
            for key in absent_keys:
                if find_key(tree, key) is not None:
                    raise QaFailure(step, f"element {key!r} should have been absent", artifacts=artifacts)
            rendered = all_text(tree)
            for text in expect_text:
                if text not in rendered:
                    raise QaFailure(step, f"missing expected text {text!r}", artifacts=artifacts)
            if validate is not None:
                validate(tree, artifacts)
            done(step)
            return tree
        except QaFailure as fail:
            if args.mode != "full":
                raise
            record_failure(fail)
            return None

    try:
        verify_scene_tooling(args.exe, env)
        done("00_tooling_preflight")
        dynamic_step(
            "00_startup_empty_home",
            [{"t": 0.4, "type": "mark", "name": "end"}],
            ("nav", "page-header", "nav-home"),
        )
        dynamic_step(
            "00_startup_empty_notes",
            [
                {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                {"t": 0.7, "type": "mark", "name": "end"},
            ],
            ("meetings-empty-state",),
            ("No meetings yet",),
        )
        seed_workspace(tmp_root)

        core_state: dict[str, Any] = {"launch_tree": {}}

        def capability(name: str, check: Callable[[], None]) -> None:
            try:
                check()
            except QaFailure as fail:
                if args.mode != "full":
                    raise
                record_failure(fail)
                coverage.setdefault("capabilities_interrupted", []).append({"capability": name, "step": fail.step})

        def check_startup() -> None:
            # 1. Clean launch and render (real headless load path, no --scene)
            launch_tree, launch_art, _ = run_step(
                step="01_launch",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=SCRIPTS_DIR / "01_launch.json",
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            for chrome_key in ("nav", "page-header", "nav-home"):
                if find_key(launch_tree, chrome_key) is None:
                    raise QaFailure("01_launch", f"missing {chrome_key} control on initial launch", artifacts=launch_art)
            new_meeting = find_key(launch_tree, "titlebar-new-meeting")
            viewport = launch_tree.get("viewport") if isinstance(launch_tree.get("viewport"), list) else []
            if new_meeting is not None and len(viewport) >= 2:
                rect = new_meeting.get("rect")
                if isinstance(rect, list) and len(rect) >= 4:
                    overflow = float(rect[0]) + float(rect[2]) - float(viewport[0])
                    if overflow > 0.5:
                        coverage.setdefault("findings", []).append(
                            {
                                "area": "startup",
                                "severity": "layout",
                                "summary": f"New meeting button is clipped by {overflow:.1f}px at 1280px width",
                                "evidence": launch_art.get("screenshot", ""),
                            }
                        )
            if sys.platform.startswith("linux") and new_meeting is not None and new_meeting.get("disabled") is True:
                help_text = str(new_meeting.get("help") or new_meeting.get("label") or "")
                if "Recording is unavailable" in help_text:
                    gap = "desktop recording: gated on Linux (updates_unix.rs:44-59)"
                    if gap not in coverage.setdefault("coverage_gaps", []):
                        coverage["coverage_gaps"].append(gap)
                    coverage["recording_gate"] = {
                        "status": "gated-on-linux",
                        "ui_text": help_text,
                        "evidence": launch_art.get("screenshot", ""),
                        "source": "src/updates_unix.rs:44-59",
                    }
            done("01_launch")
            core_state["launch_tree"] = launch_tree
            dynamic_step(
                "01b_startup_populated_notes",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                    {"t": 0.7, "type": "mark", "name": "end"},
                ],
                ("meetings-toolbar", f"meeting-{FIXTURE_MEETING_ID}"),
                ("Design sync",),
            )

        capability("startup", check_startup)

        def check_notes() -> None:
            # 2. Create/type/edit a real personal Markdown note on a synthetic meeting entry and save
            _, note_art, _ = run_step(
                step="02_note_create_edit",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=SCRIPTS_DIR / "02_note_create_edit.json",
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            notes_file = meetings_dir / FIXTURE_MEETING_ID / "notes.md"
            if not notes_file.is_file():
                raise QaFailure("02_note_create_edit", "notes.md was not created on disk", artifacts=note_art)
            saved_md = notes_file.read_text(encoding="utf-8")
            expected_md = f"# QA Routine Note\nInitial token: {NOTE_V1_TOKEN}\nEdited token: {NOTE_V2_TOKEN}"
            if saved_md != expected_md:
                raise QaFailure(
                    "02_note_create_edit",
                    f"notes.md lost exact multiline Markdown bytes (expected {expected_md!r}, got {saved_md!r})",
                    artifacts=note_art,
                )
            if args.expect_note not in saved_md:
                raise QaFailure(
                    "02_note_create_edit",
                    f"notes.md does not contain expected note substring {args.expect_note!r}",
                    artifacts=note_art,
                )
            done("02_note_create_edit")

            # 3a. Restart and verify search filtering: (a) baseline visible, (b) miss hides it, (c) token restores it
            result_key = f"meeting-{FIXTURE_MEETING_ID}"
            before_search_script = write_script(
                tmp_root,
                "03a_note_search_before",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                    {"t": 0.6, "type": "mark", "name": "end"},
                ],
            )
            before_tree, before_art, _ = run_step(
                step="03a_note_search_before",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=before_search_script,
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            if find_key(before_tree, result_key) is None:
                raise QaFailure(
                    "03a_note_search_before",
                    f"target meeting {result_key!r} not visible before search query",
                    artifacts=before_art,
                )
            done("03a_note_search_before")

            miss_search_script = write_script(
                tmp_root,
                "03a_note_search_miss",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                    {"t": 0.5, "type": "tap", "key": "search"},
                    {"t": 0.7, "paste": args.miss_query},
                    {"t": 1.0, "type": "mark", "name": "end"},
                ],
            )
            miss_tree, miss_art, _ = run_step(
                step="03a_note_search_miss",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=miss_search_script,
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            miss_input = search_input_text(miss_tree)
            if args.miss_query not in miss_input:
                raise QaFailure(
                    "03a_note_search_miss",
                    f"non-matching query {args.miss_query!r} not present in search input (got {miss_input!r})",
                    artifacts=miss_art,
                )
            if find_key(miss_tree, result_key) is not None:
                raise QaFailure(
                    "03a_note_search_miss",
                    f"search did not filter out {result_key!r} for non-matching query {args.miss_query!r}",
                    artifacts=miss_art,
                )
            done("03a_note_search_miss")

            match_search_script = write_script(
                tmp_root,
                "03a_note_search_results",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                    {"t": 0.5, "type": "tap", "key": "search"},
                    {"t": 0.7, "paste": args.expect_note},
                    {"t": 1.1, "type": "mark", "name": "end"},
                ],
            )
            search_tree, search_art, _ = run_step(
                step="03a_note_search_results",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=match_search_script,
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            search_node = find_key(search_tree, "search")
            if search_node is None:
                raise QaFailure(
                    "03a_note_search_results",
                    "search input box missing from search results tree",
                    artifacts=search_art,
                )
            match_input = search_input_text(search_tree)
            if args.expect_note not in match_input:
                raise QaFailure(
                    "03a_note_search_results",
                    f"expected query {args.expect_note!r} not present in search input (got {match_input!r})",
                    artifacts=search_art,
                )
            result_node = find_key(search_tree, result_key)
            if result_node is None:
                raise QaFailure(
                    "03a_note_search_results",
                    f"search UI did not return expected result row {result_key!r}",
                    artifacts=search_art,
                )
            search_path = search_node.get("path") or ""
            result_path = result_node.get("path") or ""
            if result_node is search_node or (search_path and result_path.startswith(f"{search_path}/")):
                raise QaFailure(
                    "03a_note_search_results",
                    "search result node must be distinct from the query input",
                    artifacts=search_art,
                )
            done("03a_note_search_results")

            # 3b. Restart, reopen the meeting note, and assert persisted note text is rendered
            reopen_script = write_script(
                tmp_root,
                "03b_note_reopen",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                    {"t": 0.5, "type": "tap", "key": result_key},
                    {"t": 1.1, "type": "tap", "key": "segment1"},
                    {"t": 1.4, "type": "mark", "name": "end"},
                ],
            )
            reopen_tree, reopen_art, _ = run_step(
                step="03b_note_reopen",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=reopen_script,
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            rendered_note = non_input_text(reopen_tree, {"search"})
            if args.expect_note not in rendered_note or NOTE_V1_TOKEN not in rendered_note:
                raise QaFailure(
                    "03b_note_reopen",
                    f"reopened note view missing persisted token {args.expect_note!r}",
                    artifacts=reopen_art,
                )
            done("03b_note_reopen")
            coverage["meeting_persistence"] = {
                "kind": "headless",
                "meeting_id": FIXTURE_MEETING_ID,
                "notes_reloaded": True,
                "source": "fixture-seeded meeting restarted against the same isolated data dir",
            }

        capability("notes", check_notes)

        def check_projects() -> None:
            # 4. Create project and verify workspace tabs respond with distinct active trees
            proj_tree, proj_art, _ = run_step(
                step="04_project_create",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=SCRIPTS_DIR / "04_project_create.json",
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            proj_id = find_project_id_in_tree(proj_tree)
            if not proj_id:
                raise QaFailure("04_project_create", "created project nav-project-* entry not found in tree", artifacts=proj_art)
            if find_key(proj_tree, "project-workspace") is None:
                raise QaFailure("04_project_create", "project workspace did not open after creation", artifacts=proj_art)
            done("04_project_create")
            core_state["proj_id"] = proj_id

            # 4b. Verify switching project tabs selects the requested tab and dispatches its own view
            tab_indicator_rects: dict[str, Any] = {}
            tab_signatures: dict[str, str] = {}
            for tab_key in PROJECT_TAB_MARKERS:
                tab_script = write_script(
                    tmp_root,
                    f"04b_{tab_key}",
                    [
                        {"t": 0.2, "type": "tap", "key": f"nav-project-{proj_id}"},
                        {"t": 0.6, "type": "tap", "key": tab_key},
                        {"t": 0.9, "type": "mark", "name": "end"},
                    ],
                )
                tab_tree, tab_art, _ = run_step(
                    step=f"04b_{tab_key}",
                    exe=args.exe,
                    tmp_root=tmp_root,
                    env=env,
                    script_path=tab_script,
                    step_deadline=args.step_deadline,
                    total_deadline_at=total_deadline_at,
                )
                tab_el = find_key(tab_tree, tab_key)
                if tab_el is None:
                    raise QaFailure(f"04b_{tab_key}", f"missing tab {tab_key!r}", artifacts=tab_art)

                live_tab_text = live_all_text(tab_tree)
                expected_marker = PROJECT_TAB_MARKERS[tab_key]
                if args.negative_control == "tab-content" and tab_key == "project-tab-meetings":
                    expected_marker = "QA_NEGATIVE_CONTROL_WRONG_TAB_CONTENT"
                if expected_marker not in live_tab_text:
                    raise QaFailure(
                        "04b_project_tabs",
                        f"tab {tab_key!r} missing expected active content {expected_marker!r}",
                        artifacts=tab_art,
                    )
                for other_key, other_marker in PROJECT_TAB_MARKERS.items():
                    if other_key != tab_key and other_marker in live_tab_text:
                        raise QaFailure(
                            "04b_project_tabs",
                            f"tab {tab_key!r} also shows active content for {other_key!r}: {other_marker!r}",
                            artifacts=tab_art,
                        )

                sel_el = find_key(tab_tree, "project-tabs-selected")
                if sel_el is None:
                    raise QaFailure(
                        "04b_project_tabs",
                        f"selected indicator missing for tab {tab_key!r}",
                        artifacts=tab_art,
                    )
                indicator_tab = tab_el
                if args.negative_control == "tab-indicator":
                    wrong_key = "project-tab-overview" if tab_key != "project-tab-overview" else "project-tab-meetings"
                    indicator_tab = find_key(tab_tree, wrong_key) or tab_el
                indicator_path = indicator_tab.get("path") or ""
                selected_path = sel_el.get("path") or ""
                path_tied = bool(indicator_path) and selected_path.startswith(f"{indicator_path}/")
                rect_tied = rects_close(sel_el.get("rect"), indicator_tab.get("rect"), tolerance=2.5)
                if not (path_tied and rect_tied):
                    raise QaFailure(
                        "04b_project_tabs",
                        f"selected indicator not tied to tab {tab_key!r}: path {selected_path!r} vs {indicator_path!r}, rect {sel_el.get('rect')!r} vs {indicator_tab.get('rect')!r}",
                        artifacts=tab_art,
                    )

                tab_indicator_rects[tab_key] = tuple(sel_el.get("rect") or ())
                tab_signatures[tab_key] = tree_signature(tab_tree)
            if len(set(tab_signatures.values())) < 4:
                raise QaFailure("04b_project_tabs", "dead click: switching project tabs did not produce 4 distinct views")
            if tab_indicator_rects and len(set(tab_indicator_rects.values())) < 4:
                raise QaFailure("04b_project_tabs", "project-tabs-selected indicator did not move for every tab")
            done("04b_project_tabs")

            # 5. Restart and verify project persistence & open it
            proj_restart_script = write_script(
                tmp_root,
                "05_project_restart_dyn",
                [
                    {"t": 0.2, "type": "tap", "key": f"nav-project-{proj_id}"},
                    {"t": 0.7, "type": "mark", "name": "end"},
                ],
            )
            proj_re_tree, proj_re_art, _ = run_step(
                step="05_project_restart",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=proj_restart_script,
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            if find_key(proj_re_tree, "project-workspace") is None:
                raise QaFailure("05_project_restart", "project workspace did not open after restart", artifacts=proj_re_art)
            if PROJECT_NAME not in all_text(proj_re_tree):
                raise QaFailure("05_project_restart", f"project {PROJECT_NAME!r} missing after restart", artifacts=proj_re_art)
            done("05_project_restart")

        capability("projects", check_projects)

        def check_chats() -> None:
            # 6a. Open Chats and verify chats page/pane is active
            chats_script = write_script(
                tmp_root,
                "06a_chats_open",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-mode-chats"},
                    {"t": 0.4, "type": "tap", "key": "nav-all-chats"},
                    {"t": 0.8, "type": "mark", "name": "end"},
                ],
            )
            chats_tree, chats_art, _ = run_step(
                step="06a_chats_open",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=chats_script,
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            if find_key(chats_tree, "chats-page") is None and find_key(chats_tree, "chats-pane") is None:
                raise QaFailure("06a_chats_open", "chats view did not open (missing chats-page/chats-pane)", artifacts=chats_art)
            geometry_error = validate_sidebar_all_chats_geometry(chats_tree)
            if geometry_error is not None:
                raise QaFailure("06a_chats_open", geometry_error, artifacts=chats_art)
            done("06a_chats_open")

        capability("chats", check_chats)

        def check_tasks() -> None:
            # 6b. Open Tasks and create a task
            chats_tasks_tree, ct_art, _ = run_step(
                step="06b_tasks_create",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=SCRIPTS_DIR / "06_chats_and_tasks.json",
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            if find_key(chats_tasks_tree, "tasks-pane") is None:
                raise QaFailure("06b_tasks_create", "tasks pane is not active after opening Tasks", artifacts=ct_art)
            tick_before = find_manual_tick_in_tree(chats_tasks_tree)
            if tick_before is None:
                raise QaFailure("06b_tasks_create", f"manual task tick for {TASK_TITLE!r} missing from tree", artifacts=ct_art)
            if TASK_TITLE not in all_text(chats_tasks_tree):
                raise QaFailure("06b_tasks_create", f"task {TASK_TITLE!r} missing from rendered tree", artifacts=ct_art)
            toggle_key = str(tick_before["key"])
            open_before_toggle = parse_open_task_count(chats_tasks_tree)
            done("06b_tasks_create")

            # 6c. Toggle the newly created task and verify its state flipped
            toggle_script = write_script(
                tmp_root,
                "06c_task_toggle",
                [
                    {"t": 0.2, "type": "tap", "key": "view-tasks"},
                    {"t": 0.6, "type": "tap", "key": toggle_key},
                    {"t": 1.1, "type": "mark", "name": "end"},
                ],
            )
            tog_tree, tog_art, _ = run_step(
                step="06c_task_toggle",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=toggle_script,
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            open_after_toggle = parse_open_task_count(tog_tree)
            tick_after = find_key(tog_tree, toggle_key)
            if tick_after is not None and not task_tick_is_done(tick_after):
                raise QaFailure(
                    "06c_task_toggle",
                    f"task toggle {toggle_key!r} remained open after click",
                    artifacts=tog_art,
                )
            if open_before_toggle is not None and open_after_toggle != open_before_toggle - 1:
                raise QaFailure(
                    "06c_task_toggle",
                    f"expected open task count {open_before_toggle - 1}, got {open_after_toggle}",
                    artifacts=tog_art,
                )
            done("06c_task_toggle")

            # 7. Restart, reveal completed tasks via Done filter, and positively assert the same task persisted as done
            tasks_re_script = write_script(
                tmp_root,
                "07_tasks_restart_done",
                [
                    {"t": 0.2, "type": "tap", "key": "view-tasks"},
                    {"t": 0.5, "type": "tap", "key": "task-status-filter"},
                    {"t": 0.8, "type": "tap", "key": "tasks-status-menu-item1"},
                    {"t": 1.15, "type": "mark", "name": "end"},
                ],
            )
            tasks_re_tree, tasks_re_art, _ = run_step(
                step="07_tasks_restart",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=tasks_re_script,
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            if find_key(tasks_re_tree, "tasks-pane") is None:
                raise QaFailure("07_tasks_restart", "tasks pane did not open after restart", artifacts=tasks_re_art)
            re_tick = find_key(tasks_re_tree, toggle_key)
            if re_tick is None:
                raise QaFailure(
                    "07_tasks_restart",
                    f"completed task {toggle_key!r} ({TASK_TITLE!r}) absent after revealing Done filter on restart",
                    artifacts=tasks_re_art,
                )
            if TASK_TITLE not in all_text(tasks_re_tree):
                raise QaFailure(
                    "07_tasks_restart",
                    f"completed task title {TASK_TITLE!r} absent after restart",
                    artifacts=tasks_re_art,
                )
            if not task_tick_is_done(re_tick) and re_tick.get("checked") is False:
                raise QaFailure("07_tasks_restart", f"task {toggle_key!r} reopened after restart", artifacts=tasks_re_art)
            done("07_tasks_restart")

        capability("tasks", check_tasks)

        def check_palette() -> None:
            # 8a. Command palette shortcut (Ctrl+K): assert finder is visible with entries
            palette_tree, palette_art, _ = run_step(
                step="08a_palette_open",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=SCRIPTS_DIR / "08_nav_palette_layout.json",
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            if find_key(palette_tree, "finder") is None:
                raise QaFailure("08a_palette_open", "Ctrl+K did not open command palette (finder missing)", artifacts=palette_art)
            finder_input_key = "finder-input"
            if args.negative_control == "palette-input":
                finder_input_key = "finder-input-negative-control"
            finder_input = find_key(palette_tree, finder_input_key)
            if finder_input is None or not is_live_element(finder_input):
                raise QaFailure(
                    "08a_palette_open",
                    f"command palette input {finder_input_key!r} missing after tap",
                    artifacts=palette_art,
                )
            finder_query = input_text(palette_tree, finder_input_key)
            expected_palette_query = PALETTE_QUERY
            if args.negative_control == "palette-query":
                expected_palette_query = "QA_NEGATIVE_CONTROL_WRONG_PALETTE_QUERY"
            if expected_palette_query not in finder_query:
                raise QaFailure(
                    "08a_palette_open",
                    f"command palette input missing query {expected_palette_query!r} (got {finder_query!r})",
                    artifacts=palette_art,
                )
            palette_rows = find_keys_prefix(palette_tree, "finder-row-")
            if not palette_rows:
                raise QaFailure("08a_palette_open", "command palette opened with zero finder-row-* entries", artifacts=palette_art)
            live_palette_rows = [el for el in palette_rows if is_live_element(el)]
            if not live_palette_rows:
                raise QaFailure(
                    "08a_palette_open",
                    "command palette has zero live finder-row-* entries after filtering",
                    artifacts=palette_art,
                )
            row_query = PALETTE_QUERY
            if args.negative_control == "palette-rows":
                row_query = "QA_NEGATIVE_CONTROL_UNMATCHED_ROW_QUERY"
            mismatched_rows = []
            for row in live_palette_rows:
                label = row.get("label")
                if not isinstance(label, str) or not label:
                    label = element_text(row)
                if row_query.casefold() not in label.casefold():
                    mismatched_rows.append(f"{row.get('key')}={label!r}")
            if mismatched_rows:
                raise QaFailure(
                    "08a_palette_open",
                    f"finder rows do not match query {row_query!r}: {', '.join(mismatched_rows)}",
                    artifacts=palette_art,
                )
            done("08a_palette_open")

        capability("palette", check_palette)
        check_finder_destinations(dynamic_step)

        def check_shortcuts() -> None:
            # 8b. Escape closes command palette and Ctrl+\ toggles sidebar state
            launch_tree = core_state.get("launch_tree") or {}
            shortcuts_script = write_script(
                tmp_root,
                "08b_shortcuts_close_sidebar",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-home"},
                    {"t": 0.5, "type": "key", "name": "k", "cmd": True},
                    {"t": 0.8, "type": "key", "name": "Escape"},
                    {"t": 1.1, "type": "key", "name": "\\", "cmd": True},
                    {"t": 1.4, "type": "mark", "name": "end"},
                ],
            )
            shortcuts_tree, shortcuts_art, _ = run_step(
                step="08b_shortcuts_close_sidebar",
                exe=args.exe,
                tmp_root=tmp_root,
                env=env,
                script_path=shortcuts_script,
                step_deadline=args.step_deadline,
                total_deadline_at=total_deadline_at,
            )
            if find_key(shortcuts_tree, "finder") is not None:
                raise QaFailure("08b_shortcuts_close_sidebar", "Escape did not close command palette", artifacts=shortcuts_art)
            nav_before = find_key(launch_tree, "nav")
            nav_after = find_key(shortcuts_tree, "nav")
            if nav_before is not None and nav_after is not None and nav_before.get("rect") == nav_after.get("rect"):
                raise QaFailure(
                    "08b_shortcuts_close_sidebar",
                    "Ctrl+\\ did not change sidebar geometry or visibility",
                    artifacts=shortcuts_art,
                )
            done("08b_shortcuts_close_sidebar")

        capability("shortcuts", check_shortcuts)

        proj_id = str(core_state.get("proj_id") or "")
        notes_file = meetings_dir / FIXTURE_MEETING_ID / "notes.md"
        result_key = f"meeting-{FIXTURE_MEETING_ID}"

        if args.mode == "full":
            if os.name != "nt":
                coverage["deleted_notes"] = "desktop delete controls are cfg(windows); fixture scenes only on Linux"
            project_link_tree = None
            if proj_id:
                project_link_tree = dynamic_step(
                    "08c_project_link_meeting",
                    [
                        {"t": 0.2, "type": "tap", "key": f"nav-project-{proj_id}"},
                        {"t": 0.6, "type": "tap", "key": "project-tab-meetings"},
                        {"t": 0.9, "type": "tap", "key": "project-toggle-link-meetings"},
                        {"t": 1.3, "type": "tap", "key": f"project-link-meeting-{FIXTURE_MEETING_ID}"},
                        {"t": 1.8, "type": "tap", "key": "project-toggle-link-meetings"},
                        {"t": 2.4, "type": "mark", "name": "end"},
                    ],
                    (f"project-meeting-{FIXTURE_MEETING_ID}",),
                    ("Design sync",),
                )
            project_link_coverage = {
                "kind": "headless",
                "project": PROJECT_NAME,
                "meeting_id": FIXTURE_MEETING_ID,
                "linked": project_link_tree is not None,
            }
            if not proj_id:
                project_link_coverage["skipped"] = "04_project_create did not complete"
            coverage["project_meeting_link"] = project_link_coverage

            def fixture_step(
                step: str,
                scene: str,
                events: list[dict[str, Any]] | None = None,
                expect_keys: tuple[str, ...] = (),
                expect_text: tuple[str, ...] = (),
                *,
                script_path: Path | None = None,
                height: int = 900,
            ) -> dict[str, Any] | None:
                try:
                    script = script_path
                    if events is not None:
                        script = write_script(tmp_root, step, events)
                    tree, artifacts, _ = run_step(
                        step=step,
                        exe=args.exe,
                        tmp_root=tmp_root,
                        env=env,
                        script_path=script,
                        step_deadline=args.step_deadline,
                        total_deadline_at=total_deadline_at,
                        size=f"1280x{height}",
                        scene=scene,
                    )
                    for key in expect_keys:
                        if find_key(tree, key) is None:
                            raise QaFailure(step, f"fixture scene {scene} missing expected element {key!r}", artifacts=artifacts)
                    rendered = all_text(tree)
                    for text in expect_text:
                        if text not in rendered:
                            raise QaFailure(step, f"fixture scene {scene} missing expected text {text!r}", artifacts=artifacts)
                    done(step)
                    return tree
                except QaFailure as fail:
                    record_failure(fail)
                    return None

            fixture_step(
                "fx_meeting_live_start",
                "live-starting",
                expect_keys=("live-pane", "live-notes-input"),
            )
            fixture_step(
                "fx_meeting_live_controls_notes",
                "live-recording",
                [
                    {"t": 0.2, "type": "tap", "key": "live-notes-input"},
                    {"t": 0.4, "paste": "Fixture scripted note"},
                    {"t": 1.0, "type": "mark", "name": "end"},
                ],
                ("live-pane", "meeting-pause", "live-notes-input"),
                ("Fixture scripted note",),
            )
            fixture_step(
                "fx_meeting_live_paused_controls",
                "meeting-parts-paused",
                expect_keys=("live-pane", "meeting-resume"),
            )
            fixture_step(
                "fx_meeting_live_transcript",
                "live-transcript-tab",
                expect_keys=("live-pane",),
                expect_text=("Morning everyone, thanks for joining.",),
            )
            fixture_step(
                "fx_meeting_live_stop",
                "live-stopping",
                expect_keys=("live-pane",),
            )
            fixture_step(
                "fx_meeting_live_ended",
                "live-ended",
                expect_keys=("live-pane", "live-notes-input"),
            )
            fixture_step(
                "fx_meeting_perf_scripted",
                "perf-meeting",
                expect_keys=("meeting-scroll",),
                expect_text=("Perf large summary meeting",),
                script_path=ROOT / "tools" / "perf" / "meeting.json",
                height=1200,
            )
            meeting_scene_steps = [
                ("live-starting", "fx_meeting_live_start"),
                ("live-recording", "fx_meeting_live_controls_notes"),
                ("meeting-parts-paused", "fx_meeting_live_paused_controls"),
                ("live-transcript-tab", "fx_meeting_live_transcript"),
                ("live-stopping", "fx_meeting_live_stop"),
                ("live-ended", "fx_meeting_live_ended"),
                ("perf-meeting", "fx_meeting_perf_scripted"),
            ]
            coverage["meeting_flow"] = {
                "kind": "fixture",
                "scenes": [scene for scene, step in meeting_scene_steps if step in completed_steps],
                "failed_scenes": [scene for scene, step in meeting_scene_steps if step not in completed_steps],
                "persistence": "tested separately in headless mode with a fixture-seeded meeting and notes reload",
            }

            check_edited_summary(tmp_root, dynamic_step)
            detail_meeting = NORTHWIND_ID
            open_detail = [
                {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                {"t": 0.5, "type": "tap", "key": f"meeting-{detail_meeting}"},
            ]
            dynamic_step(
                "09_meeting_summary",
                open_detail + [{"t": 1.7, "type": "mark", "name": "end"}],
                ("meeting-view", "meeting-facts"),
                ("Northwind onboarding review",),
            )
            dynamic_step(
                "09_meeting_notes",
                open_detail + [
                    {"t": 1.4, "type": "tap", "key": "segment1"},
                    {"t": 1.9, "type": "mark", "name": "end"},
                ],
                ("meeting-view",),
                ("Pricing page copy still open",),
            )
            dynamic_step(
                "09_meeting_transcript",
                open_detail + [
                    {"t": 1.4, "type": "tap", "key": "meeting-transcript"},
                    {"t": 1.9, "type": "mark", "name": "end"},
                ],
                ("meeting-view", "transcript-panel"),
            )
            note_clear_tree = None
            note_clear_restart_tree = None
            if "02_note_create_edit" in completed_steps:
                def validate_note_clear(_tree: dict[str, Any], artifacts: dict[str, str]) -> None:
                    cleared_md = notes_file.read_text(encoding="utf-8") if notes_file.is_file() else ""
                    if cleared_md != "":
                        raise QaFailure(
                            "09_note_clear",
                            f"confirmed clear did not empty notes.md (got {cleared_md!r})",
                            artifacts=artifacts,
                        )

                note_clear_tree = dynamic_step(
                    "09_note_clear",
                    [
                        {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                        {"t": 0.5, "type": "tap", "key": result_key},
                        {"t": 1.1, "type": "tap", "key": "segment1"},
                        {"t": 1.4, "type": "tap", "key": "personal-open"},
                        {"t": 1.8, "type": "tap", "key": "personal-input"},
                        {"t": 2.0, "type": "key", "name": "a", "cmd": True},
                        {"t": 2.2, "type": "key", "name": "Backspace"},
                        {"t": 2.5, "type": "tap", "key": "personal-save"},
                        {"t": 2.9, "type": "tap", "key": "personal-clear"},
                        {"t": 4.2, "type": "mark", "name": "end"},
                    ],
                    ("personal-open",),
                    ("Add notes",),
                    validate=validate_note_clear,
                )
                note_clear_restart_tree = dynamic_step(
                    "09_note_clear_restart",
                    [
                        {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                        {"t": 0.5, "type": "tap", "key": result_key},
                        {"t": 1.6, "type": "mark", "name": "end"},
                    ],
                    ("personal-open",),
                    ("Add notes",),
                    # A meeting without personal notes hides the Your notes tab and
                    # offers Add notes on Summary (#1613).
                    ("segment1",),
                )
            coverage["notes_crud"] = {
                "kind": "headless",
                "create_edit_reload_search": all(step in completed_steps for step in ("02_note_create_edit", "03a_note_search_results", "03b_note_reopen")),
                "exact_multiline_markdown_bytes": "02_note_create_edit" in completed_steps,
                "confirmed_clear": note_clear_tree is not None,
                "clear_reloaded_after_restart": note_clear_restart_tree is not None,
            }

            dynamic_step(
                "10_notes_menu_open",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                    {"t": 0.5, "type": "tap", "key": "meetings-title-more"},
                    {"t": 0.9, "type": "mark", "name": "end"},
                ],
                ("meetings-open-short",),
            )
            dynamic_step(
                "10_notes_menu_short",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                    {"t": 0.5, "type": "tap", "key": "meetings-title-more"},
                    {"t": 0.8, "type": "tap", "key": "meetings-open-short"},
                    {"t": 1.3, "type": "mark", "name": "end"},
                ],
                ("meeting-pane",),
                ("Short recordings",),
            )
            dynamic_step(
                "10_notes_filter_open",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                    {"t": 0.5, "type": "tap", "key": "meetings-filter"},
                    {"t": 0.9, "type": "mark", "name": "end"},
                ],
                ("meetings-filter-all", f"meetings-filter-project-{PROJECT_NAME}"),
            )
            if proj_id:
                dynamic_step(
                    "10_notes_filter_project",
                    [
                        {"t": 0.2, "type": "tap", "key": "nav-meetings"},
                        {"t": 0.5, "type": "tap", "key": "meetings-filter"},
                        {"t": 0.8, "type": "tap", "key": f"meetings-filter-project-{PROJECT_NAME}"},
                        {"t": 1.3, "type": "mark", "name": "end"},
                    ],
                    (result_key,),
                    ("Design sync",),
                )

            dynamic_step(
                "10_profile_menu",
                [
                    {"t": 0.2, "type": "tap", "key": "profile-button"},
                    {"t": 0.7, "type": "mark", "name": "end"},
                ],
                ("profile-menu-item2", "profile-menu-item3", "profile-menu-item4"),
                ("Settings",),
            )

            nav_specs = (
                ("home", "nav-home", ("home-greeting",)),
                ("notes", "nav-meetings", ("meetings-toolbar",)),
                ("tasks", "view-tasks", ("tasks-pane",)),
                ("people", "nav-people", ("people-pane",)),
                ("memory", "view-memory", ("memory-pane",)),
                ("annotations", "nav-annotations", ("annotations-refresh",)),
                ("projects", "nav-all-projects", ("projects-page",)),
            )
            for slug, nav_key, keys in nav_specs:
                dynamic_step(
                    f"11_nav_{slug}",
                    [
                        {"t": 0.2, "type": "tap", "key": nav_key},
                        {"t": 0.9, "type": "mark", "name": "end"},
                    ],
                    keys,
                )
            dynamic_step(
                "11_nav_chats",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-mode-chats"},
                    {"t": 0.5, "type": "tap", "key": "nav-all-chats"},
                    {"t": 1.0, "type": "mark", "name": "end"},
                ],
                ("chats-page", "chats-new-button"),
                ("Chats",),
            )

            settings_prefix = [
                {"t": 0.2, "type": "tap", "key": "profile-button"},
                {"t": 0.5, "type": "tap", "key": "profile-menu-item4"},
            ]
            def validate_settings(step: str, page: str, tab: int | None = None) -> Callable[[dict[str, Any], dict[str, str]], None]:
                def check(tree: dict[str, Any], artifacts: dict[str, str]) -> None:
                    error = validate_settings_tree(tree, page, tab)
                    if error is not None:
                        raise QaFailure(step, error, artifacts=artifacts)
                return check

            settings_home = dynamic_step(
                "12_settings_open",
                settings_prefix + [{"t": 1.1, "type": "mark", "name": "end"}],
                ("settings-sidebar", "settings-title", "settings-page-General"),
                validate=validate_settings("12_settings_open", "General"),
            )
            for page in SETTINGS_PAGE_NAMES:
                key = f"settings-page-{page}"
                if page != "General" and (settings_home is None or find_key(settings_home, key) is None):
                    coverage["settings_pages_not_reachable"].append(page)
                    continue
                slug = re.sub(r"[^a-z0-9]+", "-", page.lower()).strip("-")
                settings_step = f"12_settings_{slug}"
                dynamic_step(
                    settings_step,
                    settings_prefix + [
                        {"t": 0.9, "type": "tap", "key": key},
                        {"t": 1.6, "type": "mark", "name": "end"},
                    ],
                    ("settings-sidebar", "settings-title", key),
                    validate=validate_settings(settings_step, page),
                )
                if any(item == f"12_settings_{slug}" for item in completed_steps):
                    coverage["settings_pages"].append(page)
            for page, tab, slug in (
                ("Meetings", 0, "summaries"),
                ("Meetings", 1, "daily-check"),
                ("Recording", 0, "engine"),
                ("Models and agents", 1, "speech"),
            ):
                page_key = f"settings-page-{page}"
                if page in coverage["settings_pages"] or page in ("Meetings", "Recording"):
                    tab_step = f"12_settings_{slug}_tab"
                    dynamic_step(
                        tab_step,
                        settings_prefix + [
                            {"t": 0.9, "type": "tap", "key": page_key},
                            {"t": 1.2, "type": "tap", "key": f"settings-tab-{tab}"},
                            {"t": 1.9, "type": "mark", "name": "end"},
                        ],
                        ("settings-sidebar", "settings-title", f"settings-tab-{tab}"),
                        validate=validate_settings(tab_step, page, tab),
                    )

            dynamic_step(
                "13_people_open",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-people"},
                    {"t": 0.9, "type": "mark", "name": "end"},
                ],
                ("people-pane", "people-search"),
            )
            people_search = dynamic_step(
                "13_people_search",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-people"},
                    {"t": 0.5, "type": "tap", "key": "people-search"},
                    {"t": 0.7, "paste": "Priya"},
                    {"t": 1.2, "type": "mark", "name": "end"},
                ],
                ("people-clear-search",),
                ("Priya",),
            )
            person_keys = [el.get("key") for el in find_keys_prefix(people_search or {}, "person-open-") if is_live_element(el)]
            if person_keys:
                dynamic_step(
                    "13_person_detail",
                    [
                        {"t": 0.2, "type": "tap", "key": "nav-people"},
                        {"t": 0.5, "type": "tap", "key": "people-search"},
                        {"t": 0.7, "paste": "Priya"},
                        {"t": 1.0, "type": "tap", "key": person_keys[0]},
                        {"t": 1.7, "type": "mark", "name": "end"},
                    ],
                    ("person-header", "person-card"),
                    ("Priya",),
                )
            else:
                coverage["person_detail"] = "no live person-open-* row after fixture search"

            dynamic_step(
                "13_company_add",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-people"},
                    {"t": 0.5, "type": "tap", "key": "settings-tab-1"},
                    {"t": 0.8, "type": "tap", "key": "people-grouping"},
                    {"t": 0.95, "type": "tap", "key": "people-companies"},
                    {"t": 1.1, "type": "tap", "key": "company-add"},
                    {"t": 1.4, "type": "tap", "key": "company-name"},
                    {"t": 1.6, "paste": "QA Org"},
                    {"t": 1.8, "type": "tap", "key": "company-domain"},
                    {"t": 2.0, "paste": "qa.example"},
                    {"t": 2.2, "type": "tap", "key": "company-save"},
                    {"t": 3.2, "type": "mark", "name": "end"},
                ],
                (),
                ("QA Org",),
                ("company-editor",),
            )
            company_restart = dynamic_step(
                "13_company_restart",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-people"},
                    {"t": 0.5, "type": "tap", "key": "settings-tab-1"},
                    {"t": 0.8, "type": "tap", "key": "people-grouping"},
                    {"t": 0.95, "type": "tap", "key": "people-companies"},
                    {"t": 3.0, "type": "mark", "name": "end"},
                ],
                (),
                ("QA Org",),
            )
            company_rows = [
                el.get("key")
                for el in find_keys_prefix(company_restart or {}, "company-org-")
                if is_live_element(el)
            ]
            if company_rows:
                def validate_breadcrumb_external(tree: dict[str, Any], artifacts: dict[str, str]) -> None:
                    tab = find_key(tree, "settings-tab-1")
                    if tab is None or tab.get("itemSelected") is not True:
                        raise QaFailure(
                            "13_company_breadcrumb",
                            "company breadcrumb did not return to the External tab (#892)",
                            artifacts=artifacts,
                        )

                # Company detail -> People breadcrumb must land on the External tab (#892).
                dynamic_step(
                    "13_company_breadcrumb",
                    [
                        {"t": 0.2, "type": "tap", "key": "nav-people"},
                        {"t": 0.5, "type": "tap", "key": "settings-tab-1"},
                        {"t": 0.8, "type": "tap", "key": "people-grouping"},
                        {"t": 0.95, "type": "tap", "key": "people-companies"},
                        {"t": 1.3, "type": "tap", "key": company_rows[0]},
                        {"t": 1.9, "type": "tap", "key": "company-breadcrumb-parent"},
                        {"t": 2.6, "type": "mark", "name": "end"},
                    ],
                    ("people-pane", "settings-tab-1"),
                    validate=validate_breadcrumb_external,
                )
            else:
                coverage["company_breadcrumb"] = "no live company row after restart"

            def validate_people_totals(tree: dict[str, Any], artifacts: dict[str, str]) -> None:
                headers = [
                    element_text(el)
                    for el in elements_list(tree)
                    if is_live_element(el) and re.match(r"^\d+ (person|people)\b.*·", element_text(el))
                ]
                if not any(text.startswith("0 people") for text in headers):
                    raise QaFailure(
                        "13_people_search_totals",
                        f"people header totals ignore the search filter (#893): {headers!r}",
                        artifacts=artifacts,
                    )

            dynamic_step(
                "13_people_search_totals",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-people"},
                    {"t": 0.5, "type": "tap", "key": "people-search"},
                    {"t": 0.7, "paste": MISS_QUERY_DEFAULT},
                    {"t": 1.2, "type": "mark", "name": "end"},
                ],
                ("people-clear-search",),
                validate=validate_people_totals,
            )

            dynamic_step(
                "14_chat_new",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-mode-chats"},
                    {"t": 0.5, "type": "tap", "key": "nav-all-chats"},
                    {"t": 0.8, "type": "tap", "key": "chats-new-button"},
                    {"t": 1.4, "type": "mark", "name": "end"},
                ],
                ("chats-conversation", "chat-composer", "chat-send-button"),
            )
            chat_scope = dynamic_step(
                "14_chat_scope_picker",
                [
                    {"t": 0.2, "type": "tap", "key": "nav-mode-chats"},
                    {"t": 0.5, "type": "tap", "key": "nav-all-chats"},
                    {"t": 0.8, "type": "tap", "key": "chats-new-button"},
                    {"t": 1.1, "type": "tap", "key": "chat-scope-toggle"},
                    {"t": 1.6, "type": "mark", "name": "end"},
                ],
                ("chats-scope-picker", "chat-scope-all", "chat-scope-search"),
            )
            project_scope_keys = [el.get("key") for el in find_keys_prefix(chat_scope or {}, "chat-scope-proj-") if is_live_element(el)]
            if project_scope_keys:
                dynamic_step(
                    "14_chat_scope_project",
                    [
                        {"t": 0.2, "type": "tap", "key": "nav-mode-chats"},
                        {"t": 0.5, "type": "tap", "key": "nav-all-chats"},
                        {"t": 0.8, "type": "tap", "key": "chats-new-button"},
                        {"t": 1.1, "type": "tap", "key": "chat-scope-toggle"},
                        {"t": 1.4, "type": "tap", "key": project_scope_keys[0]},
                        {"t": 2.0, "type": "mark", "name": "end"},
                    ],
                    ("chats-conversation", "chat-composer"),
                    (PROJECT_NAME,),
                )
            else:
                coverage["chat_project_scope"] = "no chat-scope-proj-* choice rendered"

            if proj_id:
                dynamic_step(
                    "14_project_scoped_chat",
                    [
                        {"t": 0.2, "type": "tap", "key": "nav-all-projects"},
                        {"t": 0.5, "type": "tap", "key": f"project-card-{proj_id}"},
                        {"t": 0.9, "type": "tap", "key": "project-detail-ask"},
                        {"t": 1.7, "type": "mark", "name": "end"},
                    ],
                    ("project-workspace", "ask-overlay"),
                    (PROJECT_NAME,),
                )


            for scene, height in FIXTURE_SCENES:
                for theme in ("dark", "light"):
                    step = f"fx_{scene}-{theme}"
                    try:
                        run_step(
                            step=step,
                            exe=args.exe,
                            tmp_root=tmp_root,
                            env=env,
                            script_path=None,
                            step_deadline=min(args.step_deadline, 12.0),
                            total_deadline_at=total_deadline_at,
                            size=f"1280x{height}",
                            theme=theme,
                            scene=scene,
                        )
                    except QaFailure as fail:
                        record_failure(fail)
                        continue
                    coverage["fixture_scene_renders"] += 1
                    done(step)

            try:
                coverage["mcp_stdio"] = check_mcp_stdio(
                    args.exe, tmp_root, min(total_deadline_at, time.monotonic() + args.step_deadline)
                )
                done("17_mcp_stdio")
            except QaFailure as fail:
                coverage["mcp_stdio"] = {"status": "failed", "reason": fail.reason}
                record_failure(fail)

            run_platform_checks(args.exe, tmp_root, env, total_deadline_at, coverage, done, record_failure)

        elapsed = round(time.monotonic() - started, 3)
        gallery_count = 0
        gallery_counts: dict[str, dict[str, int]] = {"desktop": {}, "headless": {}, "fixture": {}}
        gallery_error = None
        gallery_validation_failures: list[dict[str, str]] = []
        if args.gallery:
            try:
                gallery_count, gallery_counts, gallery_validation_failures = publish_gallery(Path(args.gallery).expanduser(), tmp_root)
            except (OSError, ValueError) as exc:
                gallery_error = str(exc)
        if gallery_validation_failures:
            coverage["gallery_validation_failures"] = gallery_validation_failures
        ok = suite_result_ok(coverage, gallery_error, gallery_validation_failures)
        cleanup_tmp_workspace(tmp_root, ok, args.keep)
        return {
            "ok": ok,
            "summary": suite_summary(ok, coverage.get("unavailable", [])),
            "steps": len(completed_steps),
            "unavailable": coverage.get("unavailable", []),
            "elapsed_s": elapsed,
            "checks": CHECKS_META,
            "coverage": coverage,
            "gallery": {
                "dir": args.gallery,
                "png_count": gallery_count,
                "coverage_counts": gallery_counts,
                "error": gallery_error,
                "validation_failures": gallery_validation_failures,
            },
            "failed": None,
            "_exit_code": 0 if ok else 1,
        }
    except QaFailure as fail:
        elapsed = round(time.monotonic() - started, 3)
        marked_artifacts = mark_failed_artifacts(fail.step, fail.artifacts, fail.reason, fail.code)
        if args.gallery:
            try:
                publish_gallery(Path(args.gallery).expanduser(), tmp_root)
            except (OSError, ValueError):
                pass
        diag_path = tmp_root / "artifacts" / "diagnostics.json"
        diag_path.parent.mkdir(parents=True, exist_ok=True)
        diag = {
            "step": fail.step,
            "reason": fail.reason,
            "completed_steps": completed_steps,
            "elapsed_s": elapsed,
            "checks": CHECKS_META,
            "temp_dir": str(tmp_root),
            "artifacts": marked_artifacts,
        }
        diag_path.write_text(json.dumps(diag, indent=2) + "\n", encoding="utf-8")
        artifacts = dict(marked_artifacts)
        artifacts["diagnostics"] = str(diag_path)
        return {
            "ok": False,
            "step": fail.step,
            "reason": fail.reason,
            "elapsed_s": elapsed,
            "checks": CHECKS_META,
            "coverage": coverage,
            "gallery": {"dir": args.gallery},
            "artifacts": artifacts,
            "_exit_code": fail.code,
        }


def main() -> int:
    parser = argparse.ArgumentParser(description="Routine User-Action QA Suite for Sidenote.")
    parser.add_argument("--exe", default=default_exe(), help="Path to sidenote binary")
    parser.add_argument("--mode", choices=("short", "full"), default="short", help="short keeps the CI core pass; full adds deep desktop, fixture-scene, gallery, and serve checks")
    parser.add_argument("--deadline", type=float, default=120.0, help="Total suite deadline in seconds")
    parser.add_argument("--step-deadline", type=float, default=25.0, help="Per-step deadline in seconds")
    parser.add_argument("--gallery", default="artifacts/qa-routine-gallery", help="Directory for copied PNG/log/tree artifacts; empty disables publishing")
    parser.add_argument("--expect-note", default=NOTE_V2_TOKEN, help="Expected token in persisted note")
    parser.add_argument("--miss-query", default=MISS_QUERY_DEFAULT, help="Non-matching query for negative search control")
    parser.add_argument(
        "--negative-control",
        choices=NEGATIVE_CONTROLS,
        help="Deliberately corrupt one tab or palette oracle so that assertion must fail",
    )
    parser.add_argument("--keep", action="store_true", help="Keep temp directory on success")
    args = parser.parse_args()

    if args.mode == "full" and sys.platform == "win32":
        print("Windows full QA excludes Linux MCP loopback and X11 desktop checks.", file=sys.stderr)
    result = run_suite(args)
    code = result.pop("_exit_code", 0 if result.get("ok") else 1)
    print(json.dumps(result, separators=(",", ":")))
    return code


if __name__ == "__main__":
    sys.exit(main())
