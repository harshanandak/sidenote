"""Synthetic tests of hex_sync.py. They need Git but no network."""
from contextlib import redirect_stdout
import io
from pathlib import Path
import subprocess
import tempfile
import unittest

import hex_sync
from hex_sync import ADAPT, AUTO, SKIP, git

MANIFEST = '''
[repos.hex]
url = "https://example.test/hex"
branch = "dev"
base_sha = "{base}"
watch = ["src/audio", "src/meeting"]
ignore = ["*macos*", "site/*"]
[[files]]
local = "crates/rec/src/echo.rs"
upstream = ["src/meeting/echo.rs"]
[[files]]
local = "crates/rec/src/session.rs"
upstream = ["src/meeting/capture.rs"]
[[files]]
local = "crates/rec/src/supervisor.rs"
upstream = ["src/meeting/capture.rs"]
'''
ECHO = "".join(f"let line_{number} = {number};\n" for number in range(20))
CAPTURE = "".join(f"let step_{number} = {number};\n" for number in range(20))


def quiet(call, *args):
    out = io.StringIO()
    with redirect_stdout(out):
        result = call(*args)
    return result, out.getvalue()


class SyncTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.hex, self.root = Path(folder.name) / "hex", Path(folder.name) / "app"
        for repo in (self.hex, self.root):
            subprocess.run(["git", "init", "-q", "-b", "dev", str(repo)], check=True)
            for key, value in (("user.name", "t"), ("user.email", "t@example.test"), ("core.autocrlf", "false"),
                               ("commit.gpgsign", "false")):
                git(repo, "config", key, value)
        self.base = self.commit(self.hex, "base", {"src/meeting/echo.rs": ECHO, "src/meeting/capture.rs": CAPTURE})
        self.commit(self.root, "app", {
            "UPSTREAM_MANIFEST.toml": MANIFEST.format(base=self.base),
            "UPSTREAM_SYNC_STATE.toml": f'cursor = "{self.base}"\n[commits]\n',
            "crates/rec/src/echo.rs": "//! Ours.\n" + ECHO.replace("line_15", "sidenote_15"),
            "crates/rec/src/session.rs": CAPTURE[:CAPTURE.index("let step_10")],
            "crates/rec/src/supervisor.rs": CAPTURE[CAPTURE.index("let step_10"):]})

    def commit(self, repo, subject, files):
        for path, text in files.items():
            (repo / path).parent.mkdir(parents=True, exist_ok=True)
            (repo / path).write_text(text, encoding="utf-8", newline="\n")
        git(repo, "add", "-A")
        git(repo, "commit", "-qm", subject)
        return git(repo, "rev-parse", "HEAD").strip()

    def local(self, name):
        return (self.root / "crates/rec/src" / name).read_text(encoding="utf-8")

    def sync(self):
        return hex_sync.Sync(self.root, self.hex)

    def test_clean_pr_lands_on_a_branch_and_is_recorded(self):
        sha = self.commit(self.hex, "fix(echo): \"five\" (#7)", {
            "src/meeting/echo.rs": ECHO.replace("= 5;", "= 55;"), "src/meeting/macos.rs": "x\n", "site/a.css": "x\n"})
        code, out = quiet(self.sync().apply, "#7")
        self.assertEqual(code, 0, out)
        self.assertEqual(self.local("echo.rs"),
                         "//! Ours.\n" + ECHO.replace("line_15", "sidenote_15").replace("= 5;", "= 55;"))
        self.assertEqual(git(self.root, "branch", "--show-current").strip(), "port/hex-7")
        self.assertIn("ignored: 2 files", out)
        self.assertEqual(self.sync().state["commits"][sha],
                         {"pr": 7, "status": "ported", "note": 'fix(echo): "five" (#7)'})
        with self.assertRaisesRegex(SystemExit, "already recorded as ported"):
            self.sync().apply("7")

    def test_split_file_gets_each_hunk_where_its_code_lives(self):
        self.commit(self.hex, "capture (#8)", {
            "src/meeting/capture.rs": CAPTURE.replace("= 4;", "= 44;").replace("= 15;", "= 155;")})
        self.assertEqual(quiet(self.sync().apply, "8")[0], 0)
        self.assertIn("step_4 = 44;", self.local("session.rs"))
        self.assertIn("step_15 = 155;", self.local("supervisor.rs"))

    def test_diverged_hunk_is_listed_and_the_pr_is_not_recorded(self):
        self.commit(self.hex, "two places (#9)", {
            "src/meeting/echo.rs": ECHO.replace("= 5;", "= 55;").replace("= 15;", "= 155;"),
            "src/meeting/chapters.rs": "new\n"})
        code, out = quiet(self.sync().apply, "https://example.test/hex/pull/9")
        self.assertEqual(code, 2)
        self.assertIn("line_5 = 55;", self.local("echo.rs"))
        self.assertIn("sidenote_15 = 15;", self.local("echo.rs"))
        self.assertIn("6 of 7 old lines are here", out)
        self.assertIn("chapters.rs\n      new Hex file", out)
        self.assertEqual(self.sync().state["commits"], {})

    def test_hunk_that_fits_twice_is_never_guessed(self):
        self.commit(self.root, "copy", {"crates/rec/src/supervisor.rs": self.local("session.rs")})
        sha = self.commit(self.hex, "capture (#8)", {"src/meeting/capture.rs": CAPTURE.replace("= 4;", "= 44;")})
        plan = self.sync().plan(sha)
        self.assertEqual((plan.kind, plan.files), (ADAPT, {}))
        self.assertIn("fits in several places", plan.left[0][2])

    def test_block_that_was_adapted_by_hand_is_not_added_twice(self):
        added = "".join(f"let added_{number} = {number};\n" for number in range(4))
        spot = ECHO.index("let line_6")
        self.commit(self.root, "by hand", {"crates/rec/src/echo.rs": ECHO + added.replace("added_0", "ours_0")})
        sha = self.commit(self.hex, "echo (#7)", {"src/meeting/echo.rs": ECHO[:spot] + added + ECHO[spot:]})
        plan = self.sync().plan(sha)
        self.assertEqual((plan.kind, plan.files), (ADAPT, {}))
        self.assertIn("looks adapted before", plan.left[0][2])

    def test_file_synced_past_the_pr_is_left_alone(self):
        sha = self.commit(self.hex, "echo (#7)", {"src/meeting/echo.rs": ECHO.replace("= 5;", "= 55;")})
        text = MANIFEST.format(base=self.base).replace("echo.rs\"]", f"echo.rs@{sha}\"]")
        self.commit(self.root, "resync", {"UPSTREAM_MANIFEST.toml": text})
        self.assertEqual(self.sync().plan(sha).kind, SKIP)

    def test_missed_deletion_is_not_called_present(self):
        context = [(" ", "let a = 1;"), (" ", "let b = 2;")]
        ours = ["let a = 1;", "let b = 2;", "let old = 3; // ours"]
        self.assertIsNone(hex_sync.land({"x.rs": ours}, [*context, ("-", "let old = 3;")])[0])
        both = ["let a = 1;", "let b = 2;", "let new = 3;", "let old = 3;"]
        hunk = [*context, ("-", "let old = 3;"), ("+", "let new = 3;")]
        self.assertIsNone(hex_sync.land({"x.rs": both}, hunk)[0])
        self.assertEqual(hex_sync.land({"x.rs": both[:3]}, hunk), ("x.rs", "already present"))

    def test_earlier_port_covers_only_its_own_file(self):
        sha = self.commit(self.hex, "both (#7)", {"src/meeting/echo.rs": ECHO.replace("= 5;", "= 55;"),
                                                  "src/meeting/capture.rs": CAPTURE.replace("= 4;", "= 44;")})
        text = MANIFEST.format(base=self.base).replace('echo.rs"]', f'echo.rs"]\nported = ["{sha}"]')
        self.commit(self.root, "earlier port", {"UPSTREAM_MANIFEST.toml": text})
        self.assertEqual(quiet(self.sync().apply, "7")[0], 0)
        self.assertIn("step_4 = 44;", self.local("session.rs"))
        self.assertIn("line_5 = 5;", self.local("echo.rs"))

    def test_edit_to_an_unported_file_keeps_a_pr_from_being_auto(self):
        self.commit(self.hex, "mixer (#5)", {"src/audio/mixer.rs": "a\n"})
        sha = self.commit(self.hex, "both (#7)", {"src/audio/mixer.rs": "c\n",
                                                  "src/meeting/echo.rs": ECHO.replace("= 5;", "= 55;")})
        plan = self.sync().plan(sha)
        self.assertEqual((plan.kind, len(plan.landed)), (ADAPT, 1))
        self.assertIn("may depend on it", plan.left[0][2])

    def test_present_change_is_auto_and_changes_nothing(self):
        text = ECHO.replace("= 5;", "= 55;")
        self.commit(self.root, "by hand", {"crates/rec/src/echo.rs": text})
        sha = self.commit(self.hex, "echo (#7)", {"src/meeting/echo.rs": text})
        plan = self.sync().plan(sha)
        self.assertEqual((plan.kind, plan.files, plan.landed[0][3]), (AUTO, {}, "already present"))

    def test_removed_file_and_moved_pin_need_a_person(self):
        (self.hex / "src/meeting/echo.rs").unlink()
        sha = self.commit(self.hex, "move (#7)", {"Cargo.toml": 'transcribe-cpp = { git = "x", rev = "1" }\n'})
        plan = self.sync().plan(sha)
        self.assertEqual((plan.kind, plan.files), (ADAPT, {}))
        self.assertEqual(sorted(path for path, _, _ in plan.left), ["Cargo.toml", "src/meeting/echo.rs"])

    def test_dry_run_and_dirty_tree_change_nothing(self):
        self.commit(self.hex, "echo (#7)", {"src/meeting/echo.rs": ECHO.replace("= 5;", "= 55;")})
        quiet(self.sync().apply, "7", True)
        self.assertEqual(git(self.root, "status", "--porcelain"), "")
        (self.root / "note.txt").write_text("x", encoding="utf-8")
        with self.assertRaisesRegex(SystemExit, "working tree has changes"):
            self.sync().apply("7")

    def test_advance_stops_at_the_first_undecided_pr(self):
        site = self.commit(self.hex, "site (#1)", {"site/a.css": "x\n"})
        echo = self.commit(self.hex, "echo (#7)", {"src/meeting/echo.rs": ECHO + "let more = 1;\n"})
        last = self.commit(self.hex, "site (#3)", {"site/a.css": "y\n"})
        self.assertEqual(self.sync().plan(last).kind, SKIP)
        quiet(self.sync().advance)
        self.assertEqual(self.sync().state["cursor"], site)
        self.sync().record(echo, "echo (#7)", "skipped", "not needed")
        quiet(self.sync().advance)
        self.assertEqual(self.sync().state["cursor"], last)

    def test_windows_line_endings_survive(self):
        target = self.root / "crates/rec/src/echo.rs"
        target.write_bytes(b"one\r\ntwo\r\n")
        sync = self.sync()
        sync.write("crates/rec/src/echo.rs", [*sync.read("crates/rec/src/echo.rs")[:1], "2", ""])
        self.assertEqual(target.read_bytes(), b"one\r\n2\r\n")

    def test_drift_counts_only_sidenote_code(self):
        self.assertEqual(hex_sync.own_blocks("a\nours\n\n// note\nours2\nb\nours3\n", {"a", "b"}),
                         (3, 5, [(2, 2, 5), (1, 7, 7)]))


if __name__ == "__main__":
    unittest.main()
