"""Negative-path unit tests for the QA routine; no GUI or app process is needed."""

import importlib.util
import json
import os
from pathlib import Path
import socket
import struct
import tempfile
import threading
import unittest
from unittest.mock import patch
import zlib

MODULE_PATH = Path(__file__).with_name("run.py")
spec = importlib.util.spec_from_file_location("qa_routine_run", MODULE_PATH)
qa = importlib.util.module_from_spec(spec)
assert spec.loader is not None
spec.loader.exec_module(qa)


def chunk(tag: bytes, data: bytes) -> bytes:
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))


def write_png(path: Path, width: int = 8, height: int = 8) -> None:
    rows = []
    for y in range(height):
        row = bytearray([0])
        for x in range(width):
            value = 255 if (x + y) % 2 else 0
            row.extend((value, value, value))
        rows.append(bytes(row))
    payload = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(b"".join(rows)))
        + chunk(b"IEND", b"")
    )
    path.write_bytes(payload)


def write_capture(artifacts: Path, step: str, *, failed: bool | None = False) -> Path:
    png = artifacts / f"{step}.png"
    write_png(png)
    png.with_suffix(".json").write_text(
        json.dumps({"elements": [{"key": "root", "text": "ok", "rect": [0, 0, 8, 8]}]}) + "\n",
        encoding="utf-8",
    )
    if failed is not None:
        validation = {"step": step, "failed_attempt": failed, "reason": "synthetic failure" if failed else None}
        png.with_suffix(".validation").write_text(json.dumps(validation) + "\n", encoding="utf-8")
    return png


def remove_capture(artifacts: Path, step: str) -> None:
    for path in artifacts.glob(f"{step}.*"):
        path.unlink()


class QaRoutineNegativeTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))

    def test_false_serve_command_is_failed_not_skipped(self):
        result = qa.check_serve("/bin/false", self.root, dict(os.environ), deadline=2.0)
        self.assertEqual(result["status"], "failed")
        self.assertIn("exited with code 1", result["reason"])
        self.assertIn("stderr tail", result["reason"])

    def test_missing_serve_command_is_failed_with_process_context(self):
        result = qa.check_serve(str(self.root / "missing-sidenote"), self.root, dict(os.environ), deadline=2.0)
        self.assertEqual(result["status"], "failed")
        self.assertIn("process exit None", result["reason"])
        self.assertIn("stderr tail", result["reason"])

    def test_desktop_failed_attempt_becomes_suite_failure(self):
        desktop = {"failed_attempts": [{"step": "dx_tasks_page", "reason": "missing tasks-pane"}]}
        failures = qa.desktop_validation_failures(desktop, self.root)
        self.assertEqual([failure.step for failure in failures], ["dx_tasks_page"])
        coverage = {"failures": [{"step": failure.step, "reason": failure.reason} for failure in failures]}
        self.assertFalse(qa.suite_result_ok(coverage, None, []))

    def test_failed_capture_is_excluded_from_gallery_coverage(self):
        artifacts = self.root / "artifacts"
        artifacts.mkdir()
        write_capture(artifacts, "01_good", failed=False)
        write_capture(artifacts, "02_bad", failed=True)
        count, counts, validation_failures = qa.publish_gallery(self.root / "gallery", self.root)
        self.assertEqual(count, 2)
        self.assertEqual(validation_failures, [])
        self.assertEqual(sum(sum(area.values()) for area in counts.values()), 1)
        entries = [json.loads(line) for line in (self.root / "gallery" / "gallery-manifest.jsonl").read_text().splitlines()]
        by_step = {entry["step"]: entry for entry in entries}
        self.assertFalse(by_step["01_good"]["failed_attempt"])
        self.assertTrue(by_step["02_bad"]["failed_attempt"])
        self.assertIn("-FAILED.png", by_step["02_bad"]["png"])

    def test_unvalidated_capture_is_reported_and_excluded(self):
        artifacts = self.root / "artifacts"
        artifacts.mkdir()
        write_capture(artifacts, "01_unknown", failed=None)
        _, counts, validation_failures = qa.publish_gallery(self.root / "gallery", self.root)
        self.assertEqual(sum(sum(area.values()) for area in counts.values()), 0)
        self.assertEqual(validation_failures[0]["step"], "01_unknown")
        self.assertIn("missing positive capture validation", validation_failures[0]["reason"])

    def test_interrupted_inventory_replacement_keeps_old_gallery(self):
        artifacts = self.root / "artifacts"
        artifacts.mkdir()
        gallery = self.root / "gallery"
        write_capture(artifacts, "01_old", failed=False)
        qa.publish_gallery(gallery, self.root)
        manifest = gallery / "gallery-manifest.jsonl"
        old_manifest = manifest.read_bytes()
        old_pngs = sorted(path.name for path in gallery.glob("old-view-headless*.png"))
        self.assertTrue(old_pngs)
        unrelated = gallery / "operator-notes.txt"
        unrelated.write_text("keep me\n", encoding="utf-8")

        remove_capture(artifacts, "01_old")
        write_capture(artifacts, "02_new", failed=False)
        old_counts = (gallery / "coverage-counts.json").read_bytes()
        real_rename = qa.os.rename

        def interrupt_stage_swap(source, target):
            if Path(target) == gallery and Path(source).name.startswith(f".{gallery.name}-staging-"):
                raise RuntimeError("simulated inventory interruption")
            return real_rename(source, target)

        with patch.object(qa.os, "rename", interrupt_stage_swap):
            with self.assertRaisesRegex(RuntimeError, "simulated inventory interruption"):
                qa.publish_gallery(gallery, self.root)
        self.assertEqual(manifest.read_bytes(), old_manifest)
        self.assertEqual((gallery / "coverage-counts.json").read_bytes(), old_counts)
        for name in old_pngs:
            self.assertTrue((gallery / name).is_file(), name)
        self.assertTrue(unrelated.is_file())

        qa.publish_gallery(gallery, self.root)
        self.assertFalse(list(gallery.glob("old-view-headless*.png")))
        self.assertTrue(list(gallery.glob("new-view-headless*.png")))
        self.assertTrue(unrelated.is_file())
        self.assertNotIn("01_old", manifest.read_text(encoding="utf-8"))

    def test_failing_run_keeps_workspace(self):
        marker = self.root / "marker"
        marker.write_text("evidence", encoding="utf-8")
        qa.cleanup_tmp_workspace(self.root, ok=False, keep=False)
        self.assertTrue(marker.is_file())

    def test_successful_run_workspace_is_removed(self):
        workspace = self.root / "success-workspace"
        workspace.mkdir()
        qa.cleanup_tmp_workspace(workspace, ok=True, keep=False)
        self.assertFalse(workspace.exists())

    def test_malformed_png_decode_is_value_error(self):
        malformed = self.root / "bad.png"
        malformed.write_bytes(
            b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
            + chunk(b"IEND", b"")
        )
        with self.assertRaises(ValueError):
            qa.png_pixel_variance(malformed)

    def test_settings_validation_requires_selected_page_and_tab(self):
        tree = {
            "elements": [
                {"key": "settings-title", "text": "General"},
                {"key": "notes-identity"},
                {"key": "settings-tab-1", "itemSelected": False},
            ]
        }
        self.assertIsNone(qa.validate_settings_page_tree(tree, "General", ("notes-identity",)))
        self.assertIn("expected active page", qa.validate_settings_page_tree(tree, "Meetings", ()))
        self.assertIn("not the active tab", qa.validate_settings_tab_tree(tree, 1, ()))

    def test_sidebar_all_chats_geometry_accepts_zero_through_three_rows(self):
        def tree(chat_count, all_shift=0.0):
            elements = [{"key": "nav-mode-chats", "rect": [8, 100, 188, 22]}]
            first_row_y = 130
            for index in range(chat_count):
                elements.append({"key": f"nav-chat-chat-{index}", "rect": [8, first_row_y + index * 29, 188, 28]})
            if chat_count:
                all_y = first_row_y + (chat_count - 1) * 29 + 28 + 1
            else:
                all_y = 100 + 22 + 8
            elements.append({"key": "nav-all-chats", "rect": [8, all_y + all_shift, 188, 28]})
            return {"elements": elements}

        for count in range(4):
            with self.subTest(chat_count=count):
                self.assertIsNone(qa.validate_sidebar_all_chats_geometry(tree(count)))
        self.assertIn("vertical gap", qa.validate_sidebar_all_chats_geometry(tree(0, all_shift=29)))
        self.assertIn("vertical gap", qa.validate_sidebar_all_chats_geometry(tree(2, all_shift=29)))

    def test_inspect_socketpair_reconnect_recovers_tree(self):
        first_client_sock, first_server_sock = socket.socketpair()
        first_client = qa.InspectClient(first_client_sock)
        try:
            with self.assertRaises(TimeoutError):
                first_client.tree(timeout=0.05)
        finally:
            first_server_sock.close()

        second_client_sock, second_server_sock = socket.socketpair()

        def respond_to_tree():
            try:
                reader = second_server_sock.makefile("r", encoding="utf-8", newline="\n")
                request = json.loads(reader.readline())
                response = {
                    "jsonrpc": "2.0",
                    "id": request["id"],
                    "result": {"tree": {"elements": [{"key": "root", "text": "recovered"}]}},
                }
                second_server_sock.sendall((json.dumps(response) + "\n").encode("utf-8"))
            finally:
                second_server_sock.close()

        responder = threading.Thread(target=respond_to_tree)
        responder.start()
        recovered = qa.reconnect_inspect_client(first_client, lambda: qa.InspectClient(second_client_sock))
        try:
            _, tree = recovered.tree(timeout=1.0)
            self.assertEqual(tree["elements"][0]["text"], "recovered")
        finally:
            recovered.close()
            responder.join(1.0)
        self.assertFalse(responder.is_alive())

    def test_windows_unavailable_checks_never_pass(self):
        coverage, passed, failures = {}, [], []
        with patch.object(qa.sys, "platform", "win32"):
            qa.run_platform_checks("", Path("."), {}, 0, coverage, passed.append, failures.append)
        self.assertEqual((passed, failures), ([], []))
        self.assertEqual(coverage["unavailable"], ["15_serve_loopback", "16_desktop_live"])
        self.assertEqual(
            qa.suite_summary(True, coverage["unavailable"]),
            "passed, 2 unavailable on Windows: 15_serve_loopback, 16_desktop_live",
        )
        self.assertEqual(qa.suite_summary(True, []), "passed")
        self.assertTrue(qa.suite_summary(False, coverage["unavailable"]).startswith("failed, 2 unavailable"))
        for name in ("serve", "desktop"):
            self.assertEqual(coverage[name]["status"], "unavailable")

    def test_linux_missing_endpoint_and_tool_fail(self):
        coverage, passed, failures = {}, [], []
        with patch.object(qa.sys, "platform", "linux"), patch.object(
            qa, "check_serve", return_value={"status": "failed", "reason": "missing endpoint"}
        ), patch.object(qa.shutil, "which", return_value=None):
            qa.run_platform_checks("", Path("."), {"DISPLAY": ":1"}, float("inf"),
                                   coverage, passed.append, failures.append)
        self.assertEqual(passed, [])
        self.assertEqual([failure.step for failure in failures], ["15_serve_loopback", "16_desktop_live"])
        self.assertIn("xdotool", failures[1].reason)

    def test_settings_reject_wrong_content_even_with_correct_navigation(self):
        for page, wrong in (("Meetings", "recorder-native-note"), ("Recording", "notes-options")):
            tree = {"elements": [{"key": "settings-title", "text": page},
                                 {"key": "settings-tab-0", "itemSelected": True}, {"key": wrong}]}
            self.assertIn("missing content", qa.validate_settings_tree(tree, page))
            self.assertIn("missing content", qa.validate_settings_tree(tree, page, 0))

    def test_real_settings_tab_trees_pass_combined_validation(self):
        cases = {
            "settings-summaries-tab-headless.json": ("Meetings", 0),
            "settings-daily-check-tab-headless.json": ("Meetings", 1),
            "settings-engine-tab-headless.json": ("Recording", 0),
            "settings-speech-tab-headless.json": ("Models and agents", 1),
        }
        fixture_dir = Path(__file__).with_name("testdata")
        trees = {}
        for filename, expected in cases.items():
            payload = json.loads((fixture_dir / filename).read_text(encoding="utf-8"))
            # Translate the archived four-tab navigation, retaining its actual content.
            if expected[0] != "Models and agents":
                title = qa.find_key(payload, "settings-title")
                self.assertEqual(title["text"], "Meetings")
                title["text"] = expected[0]
                old_tab = {"summaries": 1, "daily": 2, "engine": 3}[filename.split("-")[1]]
                selected = qa.find_key(payload, f"settings-tab-{old_tab}")
                self.assertTrue(selected["itemSelected"])
                payload["elements"] = [el for el in payload["elements"]
                                       if not el.get("key", "").startswith("settings-tab-")]
                selected["key"] = f"settings-tab-{expected[1]}"
                payload["elements"].append(selected)
            trees[expected] = payload
            with self.subTest(fixture=filename, page=expected[0], tab=expected[1]):
                self.assertIsNone(qa.validate_settings_tree(payload, *expected))
        for expected, tree in trees.items():
            for wrong in cases.values():
                if wrong == expected:
                    continue
                with self.subTest(fixture=expected, wrong_page=wrong[0], wrong_tab=wrong[1]):
                    self.assertIsNotNone(qa.validate_settings_tree(tree, *wrong))


class DestinationTests(unittest.TestCase):
    def test_edited_summary_settings_on_disk(self):
        with tempfile.TemporaryDirectory() as folder:
            profile = Path(folder)
            env = qa.build_env(profile)
            job = qa.seed_edited_summary(profile)
            # Config::decode requires version and features. Features::legacy
            # and NotesSettings supply defaults inside those objects.
            path = Path(env["SIDENOTE_STATE_DIR"]) / "config.json"
            config = json.loads(path.read_bytes())
            self.assertIs(type(config["version"]), int)
            self.assertEqual(config["version"], 1)
            self.assertIn("features", config)
            self.assertIsInstance(config["features"], dict)
            self.assertTrue(all(type(value) is bool for value in config["features"].values()))
            notes = config["notes"]
            self.assertEqual((notes["engine"], notes["helper"]), ("app", "claude"))
            self.assertIs(notes["auto"], False)
            self.assertIs(type(notes["enabled_at_ms"]), int)
            self.assertEqual(notes["enabled_at_ms"], 1)
            meeting = Path(env["SIDENOTE_HEX_DIR"]) / qa.NORTHWIND_ID
            manifest = json.loads((meeting / "manifest.json").read_bytes())
            self.assertEqual((manifest["id"], manifest["status"]), (qa.NORTHWIND_ID, "complete"))
            generated = json.loads((meeting / "english-summary.json").read_bytes())
            records = json.loads((path.parent / "summary-edits.json").read_bytes())
            edit = records["edits"][f"{qa.NORTHWIND_ID}/context"]
            self.assertEqual((edit["meeting"], edit["field"]), (qa.NORTHWIND_ID, "context"))
            self.assertEqual(edit["base"], " ".join(generated["context"]))
            self.assertNotEqual(edit["text"], edit["base"])
            self.assertEqual(edit["text"], qa.EDITED_CONTEXT)
            self.assertEqual(edit["history"], [{
                "text": qa.EDITED_CONTEXT, "by": "you", "request": None, "at": "2026-11-22T00:00:00Z",
            }])
            self.assertEqual(job, path.parent / "local" / "notes-jobs" / f"{qa.NORTHWIND_ID}.json")
            receipt = json.loads(job.read_bytes())
            self.assertEqual(receipt["state"], "needs_click")
            self.assertEqual(receipt["message"], "summary edits need confirmation")
            self.assertIs(receipt["replace_summary"], True)
            self.assertIsNone(receipt.get("request"))
            self.assertIsNone(receipt.get("edit_consent"))
            self.assertRegex(receipt["generation"], "^[0-9a-f]{32}$")
            for key in ("attempts", "updated_at"):
                self.assertIs(type(receipt[key]), int)
            for key in ("model", "instructions"):
                self.assertIsInstance(receipt[key], str)

    def test_desktop_finder_uses_live_target_order(self):
        tree = {"elements": [
            {"key": "finder-row-Tasks", "label": "Tasks", "exiting": True},
            {"key": 'finder-row-Meeting("1793955600000-1")', "label": "Tasks review"},
            {"key": "finder-row-Tasks", "label": "Tasks", "path": "finder/tasks"},
            {"path": "finder/tasks/description", "text": "Tasks from your meetings"},
            {"path": "finder/tasks/outgoing", "text": "Old result", "inert": True},
            {"key": "finder-row-Settings(None)", "label": "Settings"},
        ]}
        self.assertEqual(qa.finder_row_choice(tree, "Tasks"), 1)
        self.assertEqual(qa.finder_row_choice(tree, "Tasks from your meetings"), 1)
        self.assertEqual(qa.finder_row_choice(tree, "settings"), 2)
        self.assertIsNone(qa.finder_row_choice(tree, "Old result"))

    def test_activation_checks_the_open_destination(self):
        steps = {}

        def capture(step, events, *, absent_keys, validate):
            self.assertIn("finder", absent_keys)
            self.assertEqual((events[1]["type"], events[1]["name"], events[1]["cmd"]), ("key", "k", True))
            self.assertEqual(events[2]["key"], "finder-input")
            steps[step] = (events, validate)

        qa.check_finder_destinations(capture)
        events, transcript = steps["08_finder_transcript"]
        self.assertEqual(events[-2]["key"], 'finder-row-Transcript("1793955600000-1", 1, false)')
        meeting = {"key": "more-meeting-1793955600000-1-button"}
        source = qa.FIXTURE_MEETING_SRC.parent / qa.NORTHWIND_ID / "english-transcript.md"
        turns = [line for line in source.read_text(encoding="utf-8").splitlines() if line.startswith("[")]
        self.assertTrue(turns[1].startswith("[00:00:18.000] Tom (English): "))
        words = turns[1].split("): ", 1)[1]
        self.assertIn(events[3]["paste"], words)
        self.assertEqual(sum(events[3]["paste"] in turn for turn in turns), 1)
        tree = {"elements": [
            meeting, {"key": "meeting-view"}, {"key": "transcript-panel", "path": "panel"},
            {"key": "line-1", "path": "panel/line-1"},
            {"path": "panel/line-1/body", "text": words},
        ]}
        transcript(tree, {})
        meeting["key"] = "more-meeting-1793678400000-1-button"
        with self.assertRaisesRegex(qa.QaFailure, "more-meeting-1793955600000-1"):
            transcript(tree, {})
        meeting["key"] = "more-meeting-1793955600000-1-button"
        tree["elements"][2]["path"] = "other-panel"
        with self.assertRaisesRegex(qa.QaFailure, "inside 'transcript-panel'"):
            transcript(tree, {})
        tree["elements"][2]["path"] = "panel"
        tree["elements"][-1]["inert"] = True
        with self.assertRaisesRegex(qa.QaFailure, "line-1"):
            transcript(tree, {})
        tree["elements"][-1]["inert"] = False
        tree["elements"][-1]["path"] = "panel/line-10/body"
        with self.assertRaisesRegex(qa.QaFailure, "line-1"):
            transcript(tree, {})

        events, task = steps["08_finder_task"]
        self.assertEqual(events[-2]["name"], "Enter")
        create = json.loads((qa.SCRIPTS_DIR / "06_chats_and_tasks.json").read_bytes())
        self.assertEqual([e["paste"] for e in create["events"] if "paste" in e], [events[3]["paste"]])
        title = {"key": "ptitle", "path": "tasks/detail/ptitle"}
        action = {"key": "pdone", "path": "tasks/detail/pdone", "label": "Mark not done"}
        title_text = {"path": "tasks/detail/ptitle/#0", "text": events[3]["paste"]}
        tree = {"elements": [
            {"key": "tasks-pane", "path": "tasks"}, {"key": "tasks-panel", "path": "tasks/detail"},
            {"key": "list-row", "text": qa.TASK_TITLE}, title, title_text, action,
        ]}
        task(tree, {})
        action["label"] = "Mark done"
        with self.assertRaisesRegex(qa.QaFailure, "completed manual task"):
            task(tree, {})
        action["label"] = "Mark not done"
        title["path"] = "tasks/list/ptitle"
        with self.assertRaisesRegex(qa.QaFailure, "inside 'tasks-panel'"):
            task(tree, {})
        title["path"] = "tasks/detail/ptitle"
        title_text["text"] = "Wrong task"
        with self.assertRaisesRegex(qa.QaFailure, "ptitle"):
            task(tree, {})
        title_text["text"] = qa.TASK_TITLE
        title["exiting"] = True
        with self.assertRaisesRegex(qa.QaFailure, "ptitle"):
            task(tree, {})

    def assert_worker_excluded(self, path):
        if os.name == "nt":
            import _winapi
            # store_io::open_lock requests read/write access with no sharing.
            with self.assertRaises(OSError) as caught:
                handle = _winapi.CreateFile(str(path), 0xC0000000, 0, 0, 3, 0x00200000, 0)
                _winapi.CloseHandle(handle)
            self.assertEqual(caught.exception.winerror, 32)
        else:
            import fcntl
            with path.open("r+b") as worker:
                with self.assertRaises(BlockingIOError):
                    fcntl.flock(worker, fcntl.LOCK_EX | fcntl.LOCK_NB)

    def test_regeneration_requires_preservation_and_consent(self):
        cases = {
            "success": None,
            "silent refusal": "notes-state-banner",
            "queued while disabled": "without consent",
            "inert prompt": "regenerate-dialog",
            "queued on prompt": "without consent",
            "lost edit": "ctx-0",
            "queued on cancel": "without consent",
            "replaced original": "generated summary changed",
            "no job": "cannot read replacement",
            "no consent": "missing queued replacement",
            "invalid consent": "missing queued replacement",
            "wrong request": "missing queued replacement",
            "old generation": "missing queued replacement",
            "no input": "missing queued replacement",
            "no replacement": "missing queued replacement",
        }
        for case, failure in cases.items():
            with self.subTest(case=case), tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                calls = []
                job = root / "edited-summary" / "data" / "local" / "notes-jobs" / f"{qa.NORTHWIND_ID}.json"

                def simulate(step, events, *, scene, workspace, absent_keys, validate):
                    profile, env = workspace
                    self.assertEqual(scene, "screens-summary")
                    self.assertEqual(Path(env["HOME"]), profile / "home")
                    self.assert_worker_excluded(job.parent / "worker.lock")
                    calls.append([event["key"] for event in events if event.get("type") == "tap"])
                    receipt = json.loads(job.read_bytes())
                    self.assertEqual(receipt["state"], "needs_click")
                    notes = json.loads((profile / "data" / "config.json").read_bytes())["notes"]
                    self.assertEqual(notes["helper"], None if step == "09_summary_refused" else "claude")
                    context = {"key": "ctx-0", "text": qa.EDITED_CONTEXT}
                    elements = [
                        context, {"key": "meeting-view"}, {"key": f"more-meeting-{qa.NORTHWIND_ID}-button"},
                        {"key": "notes-state-banner", "path": "banner"},
                        {"path": "banner/title", "text": "Your edits were kept"},
                        {"key": "notes-state-retry", "path": "banner/retry"},
                    ]
                    if step == "09_summary_refused":
                        elements.append({
                            "path": "elsewhere" if case == "silent refusal" else "banner/error",
                            "text": "Meeting summaries are off. Choose an agent in Meeting summary settings, then try again.",
                        })
                        if case == "queued while disabled":
                            job.write_bytes(b"{}")
                    elif step == "09_summary_prompt":
                        elements = [
                            {"key": "regenerate-dialog", "path": "dialog", "inert": case == "inert prompt"},
                            {"path": "dialog/title", "text": "Write the notes again?"},
                            {
                                "path": "dialog/body",
                                "text": "You edited this summary. Edits to lines that change will no longer show.",
                            },
                            {"key": "regenerate-keep", "path": "dialog/keep"},
                            {"key": "regenerate-confirm", "path": "dialog/confirm"},
                        ]
                        if case == "queued on prompt":
                            job.write_bytes(b"{}")
                    elif step == "09_summary_cancel":
                        if case == "lost edit":
                            context["text"] = "Original"
                        if case == "queued on cancel":
                            job.write_bytes(b"{}")
                    elif step == "09_summary_confirm":
                        elements = elements[:3]
                        self.assertIn("notes-state-retry", absent_keys)
                        if case == "replaced original":
                            (profile / "meetings" / qa.NORTHWIND_ID / "english-summary.json").write_bytes(b"{}")
                        receipt.update(
                            state="queued", helper="claude", request="try_again", generation="1" * 32,
                            input_revision="b" * 64, edit_consent="a" * 64,
                        )
                        receipt.update({
                            "invalid consent": {"edit_consent": int("1" * 64)},
                            "wrong request": {"request": "make_notes"},
                            "old generation": {"generation": "0" * 32},
                            "no input": {"input_revision": None},
                            "no replacement": {"replace_summary": False},
                        }.get(case, {}))
                        if case == "no consent":
                            del receipt["edit_consent"]
                        if case == "no job":
                            job.unlink()
                        else:
                            job.write_text(json.dumps(receipt), encoding="utf-8")
                    else:
                        self.fail(step)
                    if step != "09_summary_prompt":
                        self.assertTrue({"regenerate-dialog", "regenerate-keep", "regenerate-confirm"} <= set(absent_keys))
                    tree = {"elements": elements}
                    validate(tree, {})
                    return tree

                if failure:
                    with self.assertRaisesRegex(qa.QaFailure, failure):
                        qa.check_edited_summary(root, simulate)
                else:
                    qa.check_edited_summary(root, simulate)
                    self.assertEqual(calls, [
                        ["notes-state-retry"], ["notes-state-retry"],
                        ["notes-state-retry", "regenerate-keep"],
                        ["notes-state-retry", "regenerate-confirm"],
                    ])
                self.assertFalse(job.exists())


class McpStdioTests(unittest.TestCase):
    def test_stdio_session(self):
        popen = qa.subprocess.Popen
        server = MODULE_PATH.resolve().parent / "testdata" / "mcp_server.py"
        for case, reason in (("ok", None), ("stable", None), ("crash", "initialize failed"),
                             ("silent", "initialize timed out"),
                             ("invalid", "initialize failed"), ("id", "Invalid or failed"),
                             ("empty", "empty or invalid"), ("missing", "missing list_meetings"),
                             ("error", "list_meetings failed"), ("hang", "shutdown timed out")):
            with self.subTest(case=case), tempfile.TemporaryDirectory(prefix="QA build ") as folder:
                root = Path(folder).resolve()
                binary = root / "download" / "sidenote"
                binary.parent.mkdir()
                binary.touch()
                children = []

                def launch(command, **kwargs):
                    self.assertEqual(command[0], str(binary))
                    self.assertEqual(kwargs["creationflags"], getattr(qa.subprocess, "CREATE_NO_WINDOW", 0))
                    child = popen([qa.sys.executable, "-I", str(server), case, *command[1:]], **kwargs)
                    children.append(child)
                    return child

                with patch.object(qa.subprocess, "Popen", launch), \
                        patch.dict(os.environ, {"SIDENOTE_EXE": "installed"}):
                    deadline = qa.time.monotonic() + (2 if case in ("silent", "hang") else 10)
                    if reason:
                        with self.assertRaisesRegex(qa.QaFailure, reason):
                            qa.check_mcp_stdio(str(binary), root, deadline)
                    else:
                        self.assertEqual(qa.check_mcp_stdio(str(binary), root, deadline)["status"],
                                         "unavailable" if case == "stable" else "passed")
                    self.assertIsNotNone(children[0].poll())

    def test_refuses_unisolated_launch(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(qa.subprocess, "Popen") as launch:
            root = Path(folder)
            (root / "mcp-stdio").mkdir()
            with self.assertRaisesRegex(qa.QaFailure, "isolation"):
                qa.check_mcp_stdio("sidenote", root, float("inf"))
            launch.assert_not_called()


if __name__ == "__main__":
    unittest.main()
