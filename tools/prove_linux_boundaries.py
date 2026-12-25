#!/usr/bin/env python3
"""Cheap adoption guard: reviewed call-site inventory plus mandatory Linux boundaries."""
import argparse
from bisect import bisect_right
from contextlib import redirect_stderr, redirect_stdout
import hashlib
from io import StringIO
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

SPAWN = re.compile(r"Command::new|(?:\.|::|\b)(?:spawn|exec[vl]?[ep]?|fork|vfork|posix_spawnp?|CreateProcessW)\s*\(|\.output\s*\(|\.status\s*\(")
READ = re.compile(r"read_bounded|store_io::read|File::open|(?:std::)?fs::read(?:_to_string)?\s*\(|file_reads::(?:read|text|nofollow)|Snapshot::(?:capture|read_file|open_file)|shared_read\s*\(")
INVENTORY = Path("tools/linux-boundary-inventory.json")


def matched_lines(text):
    spans = [match.span() for pattern in (SPAWN, READ) for match in pattern.finditer(text)]
    if not spans:
        return ""
    starts = [0, *(newline.end() for newline in re.finditer("\n", text))]
    selected = set()
    for start, end in spans:
        first = bisect_right(starts, start) - 1
        stop = bisect_right(starts, end - 1)
        selected.update(range(first, stop))
    lines = text.split("\n")
    return "\n".join(lines[index].strip(" \t") for index in sorted(selected)) + "\n"


def scan_inventory(root, source):
    actual = {}
    for directory in ("src", "crates"):
        for path in (root / directory).rglob("*.rs"):
            name = path.relative_to(root).as_posix()
            selected = matched_lines(source(name))
            if selected:
                actual[name] = hashlib.sha256(selected.encode("utf-8")).hexdigest()
    return actual


def unique_entries(pairs):
    entries = {}
    for name, digest in pairs:
        assert name not in entries, f"duplicate boundary inventory key: {name}"
        entries[name] = digest
    return entries


def update(root):
    actual = scan_inventory(root, lambda name: (root / name).read_text(encoding="utf-8"))
    data = json.dumps(actual, indent=2, sort_keys=True).replace(",\n", ",\n\n") + "\n"
    path = root / INVENTORY
    with TemporaryDirectory(dir=path.parent) as directory:
        staged = Path(directory) / path.name
        staged.write_bytes(data.encode("utf-8"))
        staged.replace(path)
    print(f"Updated Linux boundary inventory ({len(actual)} files)")


def verify(root):
    def source(name):
        return (root / name).read_text(encoding="utf-8")
    worker = source("crates/sidenote-sync/src/worker.rs")
    start = worker.index("pub(crate) fn spawn")
    linux = worker[worker.index('#[cfg(target_os = "linux")]', start):worker.index("#[cfg(not(any(windows", start)]
    assert "RELAY_UNAVAILABLE" in linux and "Command::new" not in linux and ".spawn(" not in linux, "Linux decoder launch must be unavailable"
    client = source("crates/sidenote-sync/src/client.rs")
    start = client[client.index("pub fn start("):client.index("pub fn edit<")]
    assert start.index("RELAY_UNAVAILABLE") < start.index("Pool::adjacent"), "sync start must fail before worker lookup"
    second = start[start.index("pub fn start_with_worker"):]
    assert second.index("RELAY_UNAVAILABLE") < second.index("tokio::spawn"), "sync start must fail before task creation"
    stdio = worker[worker.index("pub fn run_stdio"):]
    assert stdio.index("RELAY_UNAVAILABLE") < stdio.index("suppress_crash_dialogs();"), "decoder entry must reject Linux"
    notes = source("src/core/notes/queue.rs")
    for first, last in [("pub(super) fn manifest", "fn complete"), ("fn text(", "pub(super) fn teams")]:
        body = notes[notes.index(first):notes.index(last, notes.index(first))]
        assert "Snapshot::read_file" in body and "read_bounded" not in body, "notes meeting reads must use Snapshot"
    transcript = source("src/core/notes/transcript.rs")
    assert "Snapshot::read_file" in transcript and "store_io::read_bounded" not in transcript, "notes transcript must use Snapshot"
    reads = source("src/core/file_reads.rs")
    assert "Snapshot::read_file" in reads and "Snapshot::open_file" in reads, "bounded reads must adopt pinned descriptors"
    inputs = source("src/core/meeting_router/inputs.rs")
    assert len(re.findall(r"m\.nlink\(\)\s*!=\s*1", inputs)) >= 2, "input fd must have exactly one link"
    assert "Directory::open(path.parent()" in inputs and "libc::O_NOFOLLOW" in inputs, "all path components must be pinned"
    expected = json.loads((root / INVENTORY).read_text(), object_pairs_hook=unique_entries)
    actual = scan_inventory(root, source)
    if actual != expected:
        stale = sorted(name for name in actual.keys() | expected.keys() if actual.get(name) != expected.get(name))
        raise AssertionError("stale boundary inventory: " + ", ".join(stale))
    print("PASS Linux decoder disabled; meeting reads pinned; reviewed helper/reader inventory matches")


def test_unmatched_merge(scratch, fixture, inventory, text, run):
    env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")

    def git(*args):
        command = ["git", "-c", "user.name=Boundary Fixture", "-c", "user.email=fixture", *args]
        result = subprocess.run(command, cwd=scratch, env=env, capture_output=True, text=True)
        assert result.returncode == 0, result.stdout + result.stderr

    baseline = "// Left\n" + "\n" * 10 + text + "\n" * 10 + "// Right\n"
    fixture.write_text(baseline, encoding="utf-8")
    run("--update")
    original = inventory.read_bytes()
    git("init", "--initial-branch=baseline")
    git("add", ".")
    git("commit", "-m", "Fixture baseline")

    for branch, before, after in (("left", "// Left", "// First"), ("right", "// Right", "// Second")):
        git("switch", "-c", branch, "baseline")
        fixture.write_text(baseline.replace(before, after), encoding="utf-8")
        run("--update")
        assert inventory.read_bytes() == original, f"unmatched {branch} edit changed the inventory"
        git("add", "--", "src/fixture.rs")
        git("commit", "-m", f"Edit {branch} section")

    git("merge", "--no-edit", "left")
    assert inventory.read_bytes() == original, "merging unmatched edits changed the inventory"
    merged = fixture.read_text(encoding="utf-8")
    assert "// First\n" in merged and "// Second\n" in merged, "merge must retain both edits"
    run()


def test_update(root):
    with TemporaryDirectory() as directory:
        scratch = Path(directory)
        for name in (
            "crates/sidenote-sync/src/client.rs",
            "crates/sidenote-sync/src/worker.rs",
            "src/core/file_reads.rs",
            "src/core/meeting_router/inputs.rs",
            "src/core/notes/queue.rs",
            "src/core/notes/transcript.rs",
        ):
            target = scratch / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes((root / name).read_bytes())
        inventory = scratch / INVENTORY
        inventory.parent.mkdir()
        fixture = scratch / "src/fixture.rs"
        text = 'fn example() {\n    Command::new("fixture");\n    let marker = 1;\n}\n// A\n'
        fixture.write_text(text, encoding="utf-8")

        def run(*flags, exit_code=0, cli=False):
            command = [sys.executable, "-I", str(Path(__file__).resolve()), str(scratch), *flags]
            if cli:
                result = subprocess.run(command, capture_output=True, text=True)
            else:
                with redirect_stdout(StringIO()) as out, redirect_stderr(StringIO()) as err:
                    code = entry([str(scratch), *flags])
                result = subprocess.CompletedProcess(command, code, out.getvalue(), err.getvalue())
            assert result.returncode == exit_code, result.stdout + result.stderr
            return result

        def acknowledge():
            run("--update")
            run()

        def stale(*paths, cli=False):
            assert run(exit_code=1, cli=cli).stdout.strip() == "stale boundary inventory: " + ", ".join(paths)
            acknowledge()

        def edit(content, *, changes_seal):
            previous = inventory.read_bytes()
            fixture.write_text(content, encoding="utf-8")
            if changes_seal:
                stale("src/fixture.rs")
            else:
                run()
                run("--update")
                assert inventory.read_bytes() == previous, "unmatched or edge-only edit changed the seal"

        run("--update")
        original = inventory.read_bytes()
        parsed = json.loads(original)
        digest = hashlib.sha256(b'Command::new("fixture");\n').hexdigest()
        assert parsed["src/fixture.rs"] == digest
        assert list(parsed) == sorted(parsed), "inventory keys must be sorted"
        assert original.count(b",\n\n") == len(parsed) - 1, "inventory entries must have one blank separator"
        assert original.endswith(b"\n"), "inventory must end in a newline"
        run("--update")
        assert inventory.read_bytes() == original, "unchanged inputs must reproduce the same bytes"
        run()

        unrelated = text.replace("marker = 1", "marker = 2").replace("// A", "// B")
        edit(unrelated, changes_seal=False)
        changed = unrelated.replace('"fixture"', '"changed"')
        edit(changed, changes_seal=True)

        first = 'fs::read("a  b");\n'
        second = 'fs::read("other");\n'
        for suffix in (first, first + second, first, first * 2, first, first + second, second + first):
            edit(changed + suffix, changes_seal=True)
        shifted = "\n// Unmatched line above the calls\n\n" + changed + second + first
        edit(shifted, changes_seal=False)
        edge_spaced = shifted.replace(first, '\t  fs::read("a  b"); \t\n')
        edit(edge_spaced, changes_seal=False)
        literal_changed = edge_spaced.replace('"a  b"', '"a b"')
        edit(literal_changed, changes_seal=True)
        edit(literal_changed.replace('fs::read("a b")', 'fs::read( "a b")'), changes_seal=True)

        multiline = 'fs::read\n    ("one");\n'
        edit(multiline, changes_seal=True)
        assert json.loads(inventory.read_bytes())["src/fixture.rs"] == hashlib.sha256(b'fs::read\n("one");\n').hexdigest()
        edit(multiline.replace("fs::read", "fs::read_to_string"), changes_seal=True)
        edit('fs::read("one");\n', changes_seal=True)
        reflowed = 'fs::read(\n    "one",\n);\n'
        edit(reflowed, changes_seal=True)
        edit(reflowed.replace('"one"', '"two"'), changes_seal=False)

        shared_line = b'Command::new("fixture"); fs::read("other");\n'
        edit(shared_line.decode("utf-8"), changes_seal=True)
        assert json.loads(inventory.read_bytes())["src/fixture.rs"] == hashlib.sha256(shared_line).hexdigest()

        unmatched = "fn example() {}\n"
        existing = scratch / "src/existing.rs"
        existing.write_text(unmatched, encoding="utf-8")
        run(cli=True)
        existing.write_text(text, encoding="utf-8")
        stale("src/existing.rs", cli=True)
        existing.write_text(unmatched, encoding="utf-8")
        stale("src/existing.rs")

        added = scratch / "src/new.rs"
        added.write_text(text, encoding="utf-8")
        stale("src/new.rs")
        renamed = added.rename(scratch / "src/renamed.rs")
        stale("src/new.rs", "src/renamed.rs")
        renamed.unlink()
        stale("src/renamed.rs")

        edit(text, changes_seal=True)
        current = inventory.read_text(encoding="utf-8")
        for duplicate_digest in ("0" * 64, digest):
            duplicate = f'{{\n  "src/fixture.rs": "{duplicate_digest}",\n\n'
            inventory.write_text(duplicate + current[2:], encoding="utf-8")
            assert run(exit_code=1).stdout.strip() == "duplicate boundary inventory key: src/fixture.rs"
        inventory.unlink()
        assert "FileNotFoundError" in run(exit_code=1, cli=True).stderr
        inventory.write_text("{", encoding="utf-8")
        assert "JSONDecodeError" in run(exit_code=1, cli=True).stderr
        acknowledge()

        mutations = [
            (
                "crates/sidenote-sync/src/worker.rs",
                "anyhow::bail!(crate::RELAY_UNAVAILABLE)",
                'std::process::Command::new("escape").spawn().unwrap(); anyhow::bail!(crate::RELAY_UNAVAILABLE)',
                "Linux decoder launch must be unavailable",
            ),
            (
                "src/core/notes/queue.rs",
                "inputs::Snapshot::read_file",
                "store_io::read_bounded",
                "notes meeting reads must use Snapshot",
            ),
        ]
        for name, old, new, message in mutations:
            target = scratch / name
            source = target.read_text(encoding="utf-8")
            assert old in source
            target.write_text(source.replace(old, new, 1), encoding="utf-8")
            run("--update")
            assert run(exit_code=1).stdout.strip() == message
            target.write_text(source, encoding="utf-8")
        acknowledge()
        print("PASS guard rejects an injected direct spawn and path-based meeting read after inventory update")

        test_unmatched_merge(scratch, fixture, inventory, text, run)
    print("PASS matched-line seals, stable inventory updates, and merge of unrelated edits")


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, nargs="?", default=Path(__file__).resolve().parents[1])
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--self-test", action="store_true")
    mode.add_argument("--update", action="store_true")
    args = parser.parse_args(argv)
    root = args.root
    if args.update:
        update(root)
        return
    verify(root)
    if args.self_test:
        test_update(root)


def entry(argv):
    try:
        main(argv)
    except AssertionError as error:
        print(error)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(entry(sys.argv[1:]))
