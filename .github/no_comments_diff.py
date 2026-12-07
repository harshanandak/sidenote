"""Fail when a pull request adds prohibited prose comments to Rust sources.

Rule: in tracked *.rs files outside crates/sidenote-sync/vendor/, newly added
lines may contain only Rust documentation comments (///, //!, /**, /*!), exact
// SAFETY: notes, or machine-readable // SPDX-License-Identifier: lines. All
other added comments violate no-new-prose-comments, including #[allow]
justifications, license prose headers, and commented-out code. Attributes and
code are not comments. An added comment line whose whitespace-stripped text
matches a deleted comment line in the same file and diff is treated as moved,
not new; editing the comment text makes it new and it still violates the rule.
"""
import argparse
import ast
from collections import Counter
import io
import re
import subprocess
import sys

RULE = ("no-new-prose-comments: only rustdoc (///, //!, /**, /*!), "
        "// SAFETY:, and // SPDX-License-Identifier: comments may be added")
ALLOWED = {"rustdoc", "block-rustdoc", "safety", "spdx"}
# Vendored upstream code is excluded from the workspace and keeps its original style.
EXCLUDED_PATHS = ("crates/sidenote-sync/vendor/",)
HUNK = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")
TOKEN = re.compile(
    r"//[^\n]*|/\*|(?:r|br|cr)(#*)\".*?\"\1|(?:b|c)?\"(?:\\.|[^\"\\])*\"|"
    r"(?:b)?'(?:\\(?:[nrt0\\'\"]|x[0-9A-Fa-f]{2}|u\{[0-9A-Fa-f_]+\})|[^'\\\n])'",
    re.DOTALL,
)
LABEL = {"line-comment": "plain line comment", "block-comment": "block comment"}

FAIL_DIFF = ("diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n"
             "@@ -1,2 +1,3 @@\n fn keep() {}\n+// prose added by the change.\n fn after() {}\n")

PASS_DIFF = (
    "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n"
    "@@ -1 +1,11 @@\n-// old prose that was removed.\n+// SPDX-License-Identifier: Apache-2.0\n"
    "+//! Crate documentation is rustdoc.\n+/// Public API documentation is rustdoc.\n+/**\n"
    "+ * Block rustdoc is documentation too.\n+ */\n+#[allow(dead_code)]\n+fn documented() {\n"
    "+    // SAFETY: the input pointer outlives the call.\n+    unsafe { core::ptr::read(1 as *const u8) };\n+}\n"
    "diff --git a/tools/example.py b/tools/example.py\n--- a/tools/example.py\n+++ b/tools/example.py\n"
    "@@ -1 +1,2 @@\n print(\"ok\")\n+# prose in Python is outside the Rust scope.\n"
)

DELETE_RS_PASS_DIFF = (
    "diff --git a/src/dead.rs b/src/dead.rs\n--- a/src/dead.rs\n+++ /dev/null\n"
    "@@ -1,2 +0,0 @@\n-fn dead() {}\n-// dead prose is deleted with the file.\n"
    "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n"
    "@@ -10,0 +11 @@\n+/// Allowed documentation added beside the deletion.\n"
)

DELETE_NON_RUST_PASS_DIFF = (
    "diff --git a/tools/dead.py b/tools/dead.py\n--- a/tools/dead.py\n+++ /dev/null\n@@ -1 +0,0 @@\n-print(\"dead\")\n"
    "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n"
    "@@ -10,0 +11 @@\n+/// Allowed documentation added beside the deletion.\n"
)

MOVE_VENDOR_PASS_DIFF = (
    "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n"
    "@@ -1 +1 @@\n-// prose\n+    // prose\n"
    "diff --git a/crates/sidenote-sync/vendor/spake2/src/lib.rs b/crates/sidenote-sync/vendor/spake2/src/lib.rs\n"
    "--- a/crates/sidenote-sync/vendor/spake2/src/lib.rs\n+++ b/crates/sidenote-sync/vendor/spake2/src/lib.rs\n"
    "@@ -1,0 +2 @@\n+// vendored prose is outside the enforced scope.\n"
)

EDIT_SCOPE_DELETE_FAIL_DIFF = (
    "diff --git a/src/dead.rs b/src/dead.rs\n--- a/src/dead.rs\n+++ /dev/null\n"
    "@@ -1 +0,0 @@\n-// dead prose is deleted with the file.\n"
    "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n"
    "@@ -1 +1 @@\n-// original prose.\n+// edited prose is new, not moved.\n"
    "@@ -10,0 +11 @@\n+// prose\n"
    "diff --git a/tests/domain.rs b/tests/domain.rs\n--- a/tests/domain.rs\n+++ b/tests/domain.rs\n"
    "@@ -1,0 +2 @@\n+// test-scope prose is covered.\n"
)

def covered(path):
    return path.endswith(".rs") and not any(path.startswith(prefix) for prefix in EXCLUDED_PATHS)

def diff_path(header):
    value = header.split("\t", 1)[0]
    if value.startswith('"'):
        value = ast.literal_eval(value)
        try:
            value = value.encode("latin-1").decode("utf-8")
        except UnicodeError:
            pass
    return value[2:] if value.startswith("b/") else value

def parse_unified_diff(text):
    files = {}
    path = line = old_left = new_left = None
    skip_file = False
    for raw in text.splitlines():
        if line is not None:
            if raw.startswith("\\"):
                continue
            marker = raw[:1]
            if marker not in {"+", "-", " "}:
                raise ValueError(f"malformed unified diff line: {raw[:40]!r}")
            if marker == "-":
                if not skip_file:
                    files[path]["deleted"].append(raw[1:])
                old_left -= 1
            else:
                if not skip_file:
                    files[path]["entries"].append((line, marker == "+", raw[1:]))
                new_left -= 1
                line += 1
                if marker == " ":
                    old_left -= 1
            if old_left == 0 and new_left == 0:
                line = None
            continue
        if raw.startswith("diff --git "):
            path = None
            skip_file = False
            continue
        if raw.startswith("+++ "):
            skip_file = raw[4:] == "/dev/null"
            path = None if skip_file else diff_path(raw[4:])
            continue
        match = HUNK.match(raw)
        if match:
            if path is None and not skip_file:
                raise ValueError("hunk has no target file header")
            if not skip_file:
                files.setdefault(path, {"entries": [], "deleted": []})
            line = int(match.group(3))
            old_left = int(match.group(2) or 1)
            new_left = int(match.group(4) or 1)
    if line is not None:
        raise ValueError("truncated unified diff hunk")
    return files

def line_comment_kind(token):
    if (token.startswith("///") and not token.startswith("////")) or token.startswith("//!"):
        return "rustdoc"
    body = token[2:].lstrip()
    if body.startswith("SAFETY:"):
        return "safety"
    if body.startswith("SPDX-License-Identifier:"):
        return "spdx"
    return "line-comment"

def block_comment_kind(text, at):
    if text.startswith("/*!", at) or (text.startswith("/**", at) and not text.startswith("/***", at)):
        return "block-rustdoc"
    return "block-comment"

def rust_comment_kinds(text):
    marks = {}
    line = 1
    at = 0
    end = len(text)
    def mark(kind):
        marks.setdefault(line, set()).add(kind)
    while at < end:
        token = TOKEN.search(text, at)
        if not token:
            break
        line += text.count("\n", at, token.start())
        value = token.group(0)
        if value.startswith("//"):
            mark(line_comment_kind(value))
            at = token.end()
            continue
        if value == "/*":
            kind = block_comment_kind(text, token.start())
            depth = 1
            at = token.end()
            mark(kind)
            while at < end and depth:
                if text.startswith("/*", at):
                    depth += 1
                    at += 2
                elif text.startswith("*/", at):
                    depth -= 1
                    at += 2
                else:
                    if text[at] == "\n":
                        line += 1
                    at += 1
                if depth:
                    mark(kind)
            continue
        line += value.count("\n")
        at = token.end()
    return marks

def sparse_text(entries):
    rows = [""] * max(number for number, _, _ in entries)
    for number, _, text in entries:
        rows[number - 1] = text
    return "\n".join(rows) + "\n"

def deleted_comment_texts(lines):
    if not lines:
        return Counter()
    kinds = rust_comment_kinds("\n".join(lines) + "\n")
    return Counter(lines[number - 1].strip() for number, marks in kinds.items() if marks - ALLOWED)

def git(*args):
    result = subprocess.run(["git", *args], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            encoding="utf-8", errors="replace")
    if result.returncode:
        raise ValueError(result.stderr.strip() or f"git {' '.join(args)} failed")
    return result.stdout

def diff_for_refs(base, head):
    merge_base = git("merge-base", base, head).strip()
    return git("diff", "--no-ext-diff", "--no-textconv", "--no-color", "--find-renames=50%",
               "-U0", merge_base, head)

def head_text(head, path):
    result = subprocess.run(["git", "show", f"{head}:{path}"], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if result.returncode:
        error = result.stderr.decode("utf-8", "replace").strip()
        raise ValueError(f"could not read {path} at {head}: {error}")
    return result.stdout.decode("utf-8", "replace")

def scan_diff(diff_text, head=None):
    violations = []
    for path, data in parse_unified_diff(diff_text).items():
        entries = data["entries"]
        added = [(number, text) for number, is_added, text in entries if is_added]
        if not added or not covered(path):
            continue
        kinds = rust_comment_kinds(head_text(head, path) if head else sparse_text(entries))
        moved = deleted_comment_texts(data["deleted"])
        for number, text in added:
            bad = sorted(kinds.get(number, set()) - ALLOWED)
            if not bad:
                continue
            key = text.strip()
            if moved[key]:
                moved[key] -= 1
                continue
            violations.append((path, number, bad))
    return violations

def report(diff_text, head, output):
    violations = scan_diff(diff_text, head)
    for path, line, kinds in violations:
        labels = "/".join(LABEL[kind] for kind in kinds)
        print(f"{path}:{line}: new {labels} violates {RULE}", file=output)
    if violations:
        print(f"no-comments-diff: {len(violations)} offending line(s)", file=output)
        return 1
    print("no-comments-diff: no new prohibited Rust comment lines", file=output)
    return 0

def check_fixture(name, diff, expected, fragments):
    output = io.StringIO()
    status = report(diff, None, output)
    text = output.getvalue()
    if status != expected or any(fragment not in text for fragment in fragments):
        raise ValueError(f"{name} fixture mismatch: status={status} output={text!r}")
    return text

def self_test():
    outputs = [
        ("fail", check_fixture("fail", FAIL_DIFF, 1, ["src/lib.rs:2: new plain line comment"])),
        ("pass", check_fixture("pass", PASS_DIFF, 0, ["no new prohibited"])),
        ("delete Rust pass", check_fixture("delete Rust pass", DELETE_RS_PASS_DIFF, 0, ["no new prohibited"])),
        ("delete non-Rust pass", check_fixture("delete non-Rust pass", DELETE_NON_RUST_PASS_DIFF, 0, ["no new prohibited"])),
        ("move/vendor pass", check_fixture("move/vendor pass", MOVE_VENDOR_PASS_DIFF, 0, ["no new prohibited"])),
        ("edit/scope/delete fail", check_fixture("edit/scope/delete fail", EDIT_SCOPE_DELETE_FAIL_DIFF, 1, [
            "src/lib.rs:1: new plain line comment",
            "src/lib.rs:11: new plain line comment",
            "tests/domain.rs:2: new plain line comment",
        ])),
    ]
    for name, text in outputs:
        print(f"{name} fixture output:")
        print(text, end="")
    print("no-comments-diff self-test passed")

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("refs", nargs="*", metavar="ref")
    args = parser.parse_args()
    if args.self_test:
        if args.refs:
            parser.error("--self-test does not take refs")
        self_test()
        return 0
    try:
        if not args.refs:
            diff = sys.stdin.read()
            head = None
        elif len(args.refs) == 2:
            base, head = args.refs
            diff = diff_for_refs(base, head)
        else:
            parser.error("pass base and head refs, or pipe a unified diff on stdin")
        return report(diff, head, sys.stdout)
    except (OSError, UnicodeError, ValueError) as error:
        print(f"no-comments-diff: {error}", file=sys.stderr)
        return 2

if __name__ == "__main__":
    sys.exit(main())
