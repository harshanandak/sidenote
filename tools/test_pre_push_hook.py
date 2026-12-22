"""Focused tests for .githooks/pre-push Linux boundary inventory check."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest


REPO_ROOT = Path(__file__).resolve().parents[1]
HOOK_SOURCE = REPO_ROOT / ".githooks" / "pre-push"
BOUNDARY_FILES = (
    "crates/sidenote-sync/src/client.rs",
    "crates/sidenote-sync/src/worker.rs",
    "src/core/file_reads.rs",
    "src/core/meeting_router/inputs.rs",
    "src/core/notes/queue.rs",
    "src/core/notes/transcript.rs",
    "tools/prove_linux_boundaries.py",
)


def clean_git_env():
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
    return env


class PrePushHookTests(unittest.TestCase):
    def setUp(self):
        self._tmpdir = tempfile.TemporaryDirectory()
        self.root = Path(self._tmpdir.name)
        self.remote = self.root / "remote.git"
        self.work = self.root / "work"
        self.hooks = self.root / "hooks"
        self.hooks.mkdir()
        hook = self.hooks / "pre-push"
        hook.write_bytes(HOOK_SOURCE.read_bytes())
        hook.chmod(0o755)
        self.env = clean_git_env()

        self.git(self.root, "init", "--bare", "--initial-branch=main", str(self.remote))
        self.git(self.root, "init", "--initial-branch=main", str(self.work))
        self.git(self.work, "config", "user.name", "Hook Fixture")
        self.git(self.work, "config", "user.email", "fixture@example.invalid")
        self.git(self.work, "config", "core.hooksPath", self.hooks.as_posix())
        self.git(self.work, "remote", "add", "origin", str(self.remote))

        for rel in BOUNDARY_FILES:
            target = self.work / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes((REPO_ROOT / rel).read_bytes())
        (self.work / "notes.md").write_text("initial\n", encoding="utf-8")
        self.update_inventory()
        self.git(self.work, "add", ".")
        self.git(self.work, "commit", "-m", "baseline")
        self.git(self.work, "push", "-u", "origin", "main")

    def tearDown(self):
        self._tmpdir.cleanup()

    def git(self, cwd, *args, check=True):
        result = subprocess.run(
            ["git", *args],
            cwd=cwd,
            env=self.env,
            capture_output=True,
            text=True,
        )
        if check and result.returncode != 0:
            self.fail(f"git {' '.join(args)} failed ({result.returncode}):\n{result.stdout}\n{result.stderr}")
        return result

    def update_inventory(self):
        import sys
        result = subprocess.run(
            [sys.executable, "-I", str(self.work / "tools" / "prove_linux_boundaries.py"), str(self.work), "--update"],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_stale_inventory_blocks_push(self):
        fixture = self.work / "src" / "fixture.rs"
        fixture.write_text('fn example() { Command::new("fixture"); }\n', encoding="utf-8")
        self.git(self.work, "add", "src/fixture.rs")
        self.git(self.work, "commit", "-m", "add unreviewed spawn")

        push = self.git(self.work, "push", "origin", "main", check=False)
        self.assertNotEqual(push.returncode, 0, "stale inventory must block push")
        self.assertIn("stale boundary inventory: src/fixture.rs", push.stderr)
        self.assertIn("review", push.stderr.lower())
        self.assertIn("--update", push.stderr)

    def test_fresh_inventory_passes_push(self):
        fixture = self.work / "src" / "fixture.rs"
        fixture.write_text('fn example() { Command::new("fixture"); }\n', encoding="utf-8")
        self.update_inventory()
        self.git(self.work, "add", "src/fixture.rs", "tools/linux-boundary-inventory.json")
        self.git(self.work, "commit", "-m", "add reviewed spawn")

        push = self.git(self.work, "push", "origin", "main", check=False)
        self.assertEqual(push.returncode, 0, push.stdout + push.stderr)

    def test_checks_commit_not_uncommitted_edits(self):
        (self.work / "notes.md").write_text("docs only\n", encoding="utf-8")
        self.git(self.work, "add", "notes.md")
        self.git(self.work, "commit", "-m", "docs change")

        # Leave a stale Rust file uncommitted in the working tree.
        (self.work / "src" / "dirty.rs").write_text('fn bad() { Command::new("dirty"); }\n', encoding="utf-8")

        push = self.git(self.work, "push", "origin", "main", check=False)
        self.assertEqual(push.returncode, 0, push.stdout + push.stderr)

    def test_checks_commit_not_uncommitted_fix(self):
        fixture = self.work / "src" / "fixture.rs"
        fixture.write_text('fn example() { Command::new("fixture"); }\n', encoding="utf-8")
        self.git(self.work, "add", "src/fixture.rs")
        self.git(self.work, "commit", "-m", "stale commit")

        # Refresh inventory only in the working tree, not in the commit being pushed.
        self.update_inventory()

        push = self.git(self.work, "push", "origin", "main", check=False)
        self.assertNotEqual(push.returncode, 0, "uncommitted inventory update must not hide stale commit")
        self.assertIn("stale boundary inventory: src/fixture.rs", push.stderr)

    def test_no_rust_change_skips_check(self):
        # Unusable interpreters come first on PATH, so a push that reaches the check fails.
        stubs = self.root / "stubs"
        stubs.mkdir()
        for name in ("python3", "python"):
            stub = stubs / name
            stub.write_bytes(b"#!/bin/sh\nexit 1\n")
            stub.chmod(0o755)
        self.env["PATH"] = os.pathsep.join((str(stubs), self.env.get("PATH", "")))

        (self.work / "notes.md").write_text("updated\n", encoding="utf-8")
        self.git(self.work, "add", "notes.md")
        self.git(self.work, "commit", "-m", "non-rust commit")
        push = self.git(self.work, "push", "origin", "main", check=False)
        self.assertEqual(push.returncode, 0, push.stdout + push.stderr)

        (self.work / "src" / "fixture.rs").write_text("fn example() {}\n", encoding="utf-8")
        self.git(self.work, "add", "src/fixture.rs")
        self.git(self.work, "commit", "-m", "rust commit")
        push = self.git(self.work, "push", "origin", "main", check=False)
        self.assertNotEqual(push.returncode, 0, "a push that needs the check must reach the stubs")
        self.assertIn("could not find Python", push.stderr)

    def test_new_branch_and_branch_deletion(self):
        self.git(self.work, "switch", "-c", "feature/new")
        (self.work / "notes.md").write_text("branch docs\n", encoding="utf-8")
        self.git(self.work, "add", "notes.md")
        self.git(self.work, "commit", "-m", "branch docs")

        push_new = self.git(self.work, "push", "-u", "origin", "feature/new", check=False)
        self.assertEqual(push_new.returncode, 0, push_new.stdout + push_new.stderr)

        push_stale_branch = self.git(self.work, "switch", "-c", "feature/stale")
        self.assertEqual(push_stale_branch.returncode, 0)
        (self.work / "src" / "stale_branch.rs").write_text('fn bad() { Command::new("stale"); }\n', encoding="utf-8")
        self.git(self.work, "add", "src/stale_branch.rs")
        self.git(self.work, "commit", "-m", "stale rust on new branch")

        blocked = self.git(self.work, "push", "-u", "origin", "feature/stale", check=False)
        self.assertNotEqual(blocked.returncode, 0, "stale new branch must be blocked")
        self.assertIn("stale boundary inventory: src/stale_branch.rs", blocked.stderr)

        self.git(self.work, "switch", "main")
        delete = self.git(self.work, "push", "origin", "--delete", "feature/new", check=False)
        self.assertEqual(delete.returncode, 0, delete.stdout + delete.stderr)


if __name__ == "__main__":
    unittest.main()
