"""Synthetic tests of the upstream manifest guard and watcher. No network."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import check_upstream_seam as seam
import hex_upstream_watch as watch

BASE, CPP, RUNE = "a" * 40, "b" * 40, "c" * 40
MANIFEST = f'''
[zones]
port = ["crates/rec/src"]
interop = ["src/recorder"]
product = ["src/core", "src/ui"]
[repos.hex]
url = "https://example.test/hex"
base_sha = "{BASE}"
[repos.transcribe_cpp]
url = "https://example.test/cpp"
pinned_sha = "{CPP}"
cargo = ["crates/rec/Cargo.toml"]
[repos.rune]
url = "https://example.test/rune"
pinned_sha = "{RUNE}"
cargo = ["Cargo.toml"]
[[files]]
local = "crates/rec/src/echo.rs"
upstream = ["src/meeting/echo.rs"]
'''


class SeamTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        for zone in ("src/core", "src/ui", "src/recorder"):
            (self.root / zone).mkdir(parents=True)
        self.write("UPSTREAM_MANIFEST.toml", MANIFEST)
        self.write("UPSTREAM_SYNC_STATE.toml", f'cursor = "{BASE}"\n[commits]\n')
        self.write("THIRD_PARTY_NOTICES.md",
                   f"https://example.test/hex {BASE} crates/rec https://example.test/cpp/tree/{CPP}")
        self.write("Cargo.toml", f'[patch.crates-io]\nw = {{ git = "https://example.test/rune", rev = "{RUNE}" }}\n')
        self.write("crates/rec/Cargo.toml",
                   f'[dependencies]\nt = {{ git = "https://example.test/cpp", rev = "{CPP}" }}\n')
        self.write("crates/rec/src/echo.rs", "//! Adapted from Hex\n//! `src/meeting/echo.rs` (MIT).\n")

    def write(self, path, text):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8")

    def replace(self, path, old, new):
        self.write(path, (self.root / path).read_text(encoding="utf-8").replace(old, new))

    def assert_problem(self, text):
        problems = seam.check(self.root)
        self.assertTrue(any(text in problem for problem in problems), problems)

    def test_repository_and_fixture_pass(self):
        self.assertEqual(seam.check(self.root), [])
        self.assertEqual(seam.check(ROOT), [])

    def test_app_imports_fail_with_their_line(self):
        for code in ("use sidenote::core::x;", "use sidenote as app;", "use crate::ui::X;", "use crate::{a, core::y};",
                     '#[path = "../../../src/core/x.rs"] mod x;', 'include!("../../../src/ui/x.rs");'):
            with self.subTest(code):
                self.write("crates/rec/src/new.rs", "fn a() {}\n" + code)
                self.assert_problem("crates/rec/src/new.rs:2: port code")

    def test_std_core_siblings_and_comments_pass(self):
        self.write("crates/rec/src/new.rs", "//! See `crate::ui`.\nuse core::fmt;\nuse sidenote_recorder::x;\n"
                   "use crate::{a::core, b};\nfn a() {} // sidenote::core\n")
        self.assertEqual(seam.check(self.root), [])

    def test_app_dependency_fails_even_when_renamed(self):
        self.replace("crates/rec/Cargo.toml", "[dependencies]",
                     "[target.'cfg(windows)'.dev-dependencies]\n"
                     'app = { package = "sidenote", path = "../.." }\n[dependencies]')
        self.assert_problem("must not depend on the sidenote app")

    def test_unmapped_port_and_missing_file_fail(self):
        self.write("crates/rec/src/tags.rs", "//! Ported from Hex `src/meeting/tags.rs` (MIT).\n")
        self.assert_problem("src/meeting/tags.rs, which UPSTREAM_MANIFEST.toml does not map")
        (self.root / "crates/rec/src/echo.rs").unlink()
        self.assert_problem("echo.rs does not exist")

    def test_every_source_in_the_port_sentence_must_be_mapped(self):
        self.write("crates/rec/src/echo.rs", "//! Adapted from Hex `src/meeting/echo.rs` (MIT) and\n"
                   "//! `src/meeting/seam.rs` (MIT). Hex also has `src/meeting/unported.rs`.\n")
        self.assertEqual(seam.check(self.root), [
            "crates/rec/src/echo.rs: header names Hex src/meeting/seam.rs, which UPSTREAM_MANIFEST.toml does not map"])

    def test_pin_notice_and_sha_drift_fail(self):
        self.replace("Cargo.toml", RUNE, CPP)
        self.assert_problem("Cargo.toml: rune pins")
        self.replace("THIRD_PARTY_NOTICES.md", CPP, RUNE)
        self.assert_problem("transcribe.cpp pin differs")
        self.replace("UPSTREAM_MANIFEST.toml", 'echo.rs"]', 'echo.rs@abc123"]')
        self.assert_problem("'abc123' is not a full commit SHA")

    def test_malformed_sync_state_fails(self):
        self.write("UPSTREAM_SYNC_STATE.toml",
                   f'cursor = "abc"\n[commits]\n{CPP} = {{ pr = 1, status = "maybe", note = "x" }}\n')
        self.assert_problem("'abc' is not a full commit SHA")
        self.assert_problem(f"{CPP} needs a pr")


class WatchTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def repo(self, name):
        subprocess.run(["git", "init", "-q", "-b", "dev", str(self.root / name)], check=True)
        return self.root / name

    def commit(self, repo, subject, path, text):
        target = repo / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8", newline="\n")
        watch.git(repo, "add", "-A")
        watch.git(repo, "-c", "user.name=t", "-c", "user.email=t@example.test", "commit", "-qm", subject)
        return watch.git(repo, "rev-parse", "HEAD").strip()

    def test_digest_lists_only_relevant_unported_commits(self):
        cpp, hex_dir = self.repo("cpp"), self.repo("hex")
        ours = self.commit(cpp, "pinned", "src/a.cpp", "1")
        self.commit(cpp, "swift only", "bindings/swift/a.swift", "1")
        theirs = self.commit(cpp, "engine fix", "src/a.cpp", "2")
        self.commit(hex_dir, "pin", "Cargo.toml", f'transcribe-cpp = {{ git = "x", rev = "{theirs}" }}\n')
        base = self.commit(hex_dir, "first", "src/meeting/echo.rs", "1\n")
        ported = self.commit(hex_dir, "already ported", "src/meeting/echo.rs", "2\n")
        self.commit(hex_dir, "echo fix", "src/meeting/echo.rs", "3\n")
        self.commit(hex_dir, "mac only", "src/meeting/macos.rs", "1\n")
        self.commit(hex_dir, "dictation only", "src/dictation.rs", "1\n")
        self.commit(hex_dir, "new feature", "src/meeting/chapters.rs", "1\n")
        decided = self.commit(hex_dir, "decided against", "src/meeting/echo.rs", "3\n4\n")
        watch.git(hex_dir, "switch", "-qc", "topic")
        self.commit(hex_dir, "inside a merged PR", "src/meeting/echo.rs", "3\n4\n5\n")
        watch.git(hex_dir, "switch", "-q", "dev")
        watch.git(hex_dir, "-c", "user.name=t", "-c", "user.email=t@example.test", "merge", "-q", "--no-ff", "topic",
                  "-m", "Merge pull request #2 from x/topic")
        merged = watch.git(hex_dir, "rev-parse", "HEAD").strip()
        row = {"pr": 1, "status": "skipped", "note": "x"}
        state = {"cursor": ported, "commits": {decided: row, merged: row}}
        manifest = {"repos": {
            "hex": {"url": "https://h", "branch": "dev", "base_sha": base,
                    "watch": ["src/meeting"], "ignore": ["*macos*", "src/dictation*"]},
            "transcribe_cpp": {"url": "https://c", "pinned_sha": ours, "ignore": ["*.swift"]}},
            "files": [{"local": "a/echo.rs", "ported": [ported],
                       "upstream": ["src/meeting/echo.rs", "src/dictation.rs"]}]}
        text = watch.digest(manifest, state, hex_dir, cpp, self.root)
        files, fresh = text.split("## New commits")
        self.assertIn("echo fix", files)
        self.assertIn("new feature", fresh)
        self.assertIn("engine fix", fresh)
        for noise in ("already ported", "mac only", "dictation only", "swift only", "decided against", "inside a merged PR"):
            self.assertNotIn(noise, text)
        self.assertIn("+3", (self.root / "echo--src-meeting-echo.rs.patch").read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
