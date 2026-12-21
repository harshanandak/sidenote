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
import json
import math
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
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
        if not k.startswith(("HEX_MEETING_", "SIDENOTE_"))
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
        },
    }
    (data_dir / "config.json").write_text(json.dumps(config, indent=2) + "\n", encoding="utf-8")
    dst = meetings_dir / FIXTURE_MEETING_ID
    if FIXTURE_MEETING_SRC.is_dir():
        shutil.copytree(FIXTURE_MEETING_SRC, dst, dirs_exist_ok=True)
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
    script_path: Path,
    step_deadline: float,
    total_deadline_at: float,
    at: str = "mark:end",
    size: str = "1280x900",
    theme: str = "dark",
) -> tuple[dict[str, Any], dict[str, str], str]:
    artifacts_dir = tmp_root / "artifacts"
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
        "--size", size,
        "--theme", theme,
        "--scale", "1",
        "--script", str(script_path),
        "--at", at,
        "--realtime",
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
            raise QaFailure(
                step,
                f"step timed out after {timeout:.2f}s",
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
    if not tree_path.is_file() or tree_path.stat().st_size == 0:
        raise QaFailure(step, "tree JSON was not written or is empty", artifacts=artifacts)

    try:
        tree = load_tree(tree_path)
    except json.JSONDecodeError as exc:
        raise QaFailure(step, f"invalid tree JSON: {exc}", artifacts=artifacts) from exc

    assert_layout_sane(tree, step, artifacts)
    return tree, artifacts, output


def write_script(tmp_root: Path, name: str, events: list[dict[str, Any]]) -> Path:
    path = tmp_root / "scripts" / f"{name}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps({"events": events}, indent=2) + "\n", encoding="utf-8")
    return path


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


def run_suite(args: argparse.Namespace) -> dict[str, Any]:
    started = time.monotonic()
    total_deadline_at = started + args.deadline
    tmp_root = Path(tempfile.mkdtemp(prefix="sidenote-qa-routine-"))
    env = build_env(tmp_root)
    seed_workspace(tmp_root)
    data_dir = tmp_root / "data"
    meetings_dir = tmp_root / "meetings"
    completed_steps: list[str] = []

    def done(name: str) -> None:
        completed_steps.append(name)

    try:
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
        if find_key(launch_tree, "nav-home") is None:
            raise QaFailure("01_launch", "missing nav-home control on initial launch", artifacts=launch_art)
        done("01_launch")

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
        if NOTE_V1_TOKEN not in saved_md or args.expect_note not in saved_md:
            raise QaFailure(
                "02_note_create_edit",
                f"notes.md missing expected content (expect {args.expect_note!r})",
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
                {"t": 0.8, "type": "tap", "key": "notes-inspector-open"},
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
        done("06a_chats_open")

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

        # 8b. Escape closes command palette and Ctrl+\ toggles sidebar state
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

        elapsed = round(time.monotonic() - started, 3)
        if not args.keep:
            shutil.rmtree(tmp_root, ignore_errors=True)
        return {
            "ok": True,
            "steps": len(completed_steps),
            "elapsed_s": elapsed,
            "checks": CHECKS_META,
            "failed": None,
        }
    except QaFailure as fail:
        elapsed = round(time.monotonic() - started, 3)
        diag_path = tmp_root / "artifacts" / "diagnostics.json"
        diag_path.parent.mkdir(parents=True, exist_ok=True)
        diag = {
            "step": fail.step,
            "reason": fail.reason,
            "completed_steps": completed_steps,
            "elapsed_s": elapsed,
            "checks": CHECKS_META,
            "temp_dir": str(tmp_root),
            "artifacts": fail.artifacts,
        }
        diag_path.write_text(json.dumps(diag, indent=2) + "\n", encoding="utf-8")
        artifacts = dict(fail.artifacts)
        artifacts["diagnostics"] = str(diag_path)
        return {
            "ok": False,
            "step": fail.step,
            "reason": fail.reason,
            "elapsed_s": elapsed,
            "checks": CHECKS_META,
            "artifacts": artifacts,
            "_exit_code": fail.code,
        }


def main() -> int:
    parser = argparse.ArgumentParser(description="Routine User-Action QA Suite for Sidenote.")
    parser.add_argument("--exe", default=default_exe(), help="Path to sidenote binary")
    parser.add_argument("--deadline", type=float, default=120.0, help="Total suite deadline in seconds")
    parser.add_argument("--step-deadline", type=float, default=25.0, help="Per-step deadline in seconds")
    parser.add_argument("--expect-note", default=NOTE_V2_TOKEN, help="Expected token in persisted note")
    parser.add_argument("--miss-query", default=MISS_QUERY_DEFAULT, help="Non-matching query for negative search control")
    parser.add_argument(
        "--negative-control",
        choices=NEGATIVE_CONTROLS,
        help="Deliberately corrupt one tab or palette oracle so that assertion must fail",
    )
    parser.add_argument("--keep", action="store_true", help="Keep temp directory on success")
    args = parser.parse_args()

    result = run_suite(args)
    code = result.pop("_exit_code", 0 if result.get("ok") else 1)
    print(json.dumps(result, separators=(",", ":")))
    return code


if __name__ == "__main__":
    sys.exit(main())
