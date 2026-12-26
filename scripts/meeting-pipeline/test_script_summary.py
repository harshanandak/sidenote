import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import patch


class ScriptSummary(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        root = Path(folder.name).resolve()
        self.meeting = root / "local/meeting-inputs/300-400"
        self.meeting.mkdir(parents=True)
        self.export = root / "notes.md"
        self.export.write_text("# Calendar\n", encoding="utf-8")
        self.manifest = self.meeting / "manifest.json"
        self.manifest.write_text(json.dumps(dict(status="complete", title="Calendar",
            title_source="calendar", export_path=str(self.export))), encoding="utf-8")
        self.original = {"title": "First", "context": ["Before"]}
        self.source = self.meeting / "english-summary.json"
        self.source.write_text(json.dumps(self.original), encoding="utf-8")
        self.edits = root / "summary-edits.json"
        self.edits.write_bytes(b"opaque")
        (self.meeting / "english-transcript.md").write_text(
            "[00:00:01] You (en): Hello\n", encoding="utf-8")
        env = patch.dict(os.environ, APPDATA=str(root), SIDENOTE_DATA_DIR=str(root),
                         HEX_EXPORT_ROOTS=str(root), SIDENOTE_NOTES_QUERY_EXE="fixture.exe")
        env.start()
        self.addCleanup(env.stop)
        module = runpy.run_path(Path(__file__).with_name("hex-meeting-publish.py"))
        self.publish = module["publish"]
        self.render = module["renderer"]()
        query = patch("subprocess.run")
        self.run = query.start()
        self.addCleanup(query.stop)
        self.md = self.meeting / "english-summary.md"

    def tearDown(self):
        self.assertEqual(self.source.read_bytes(), json.dumps(self.original).encode())
        self.assertEqual(self.edits.read_bytes(), b"opaque")

    def respond(self, summary, version, changed):
        self.run.return_value.stdout = json.dumps(dict(
            version=version, title_changed=changed, summary=summary)).encode()

    def test_joined_publish_uses_one_view_for_all_fields(self):
        self.respond({"title": "New title", "context": ["New context"],
                      "topics": [{"title": "New heading", "points": [{"text": "New point"}]}],
                      "verify": ["New check"]}, "user_edited", True)
        self.publish(self.meeting)
        self.run.assert_called_once()
        self.assertEqual(self.run.call_args.args[0], ["fixture.exe", "--script-summary", self.meeting])
        notes = json.loads(self.manifest.read_bytes())["notes"]
        page = next(self.render.viewer_dir().glob("300-400-*.html"))
        for text in (notes["title"] + notes["summary"], self.md.read_text(encoding="utf-8"),
                     page.read_text(encoding="utf-8"), self.export.read_text(encoding="utf-8")):
            for line in ("New title", "New context", "New heading", "New point", "New check",
                         "Summary edited by you"):
                self.assertIn(line, text)
            self.assertNotIn("Before", text)

    def test_original_keeps_calendar_title_and_bytes(self):
        self.respond(self.original, "ai_original", False)
        self.render.render(self.meeting)
        expected = "# Calendar\n\n**1 min**\n\n## Context\n\n- Before\n\n## Discussion\n"
        self.assertEqual(self.md.read_bytes(), expected.replace("\n", os.linesep).encode())

    def test_unreadable_render_warns(self):
        self.run.side_effect = FileNotFoundError()
        page = self.render.render(self.meeting)
        for path in (page, self.md):
            text = path.read_text(encoding="utf-8")
            self.assertIn("Could not read saved summary edits", text)
            self.assertIn("Before", text)

    def test_unreadable_publish_stops_before_writing(self):
        before = {p: p.read_bytes() for p in self.meeting.iterdir()}
        self.run.side_effect = subprocess.CalledProcessError(2, "fixture.exe")
        with self.assertRaisesRegex(SystemExit, "Could not read saved summary edits"):
            self.publish(self.meeting)
        self.assertEqual(before, {p: p.read_bytes() for p in self.meeting.iterdir()})
        self.assertEqual(self.export.read_text(encoding="utf-8"), "# Calendar\n")

    def test_invalid_query_response_stops_publish(self):
        self.run.return_value.stdout = b"{}"
        with self.assertRaisesRegex(SystemExit, "Publishing stopped"):
            self.publish(self.meeting)
