"""Fail when a pull request adds prohibited prose comments to Rust sources.

Rule: in src/**/*.rs and crates/**/*.rs, newly added lines may contain only
Rust documentation comments (///, //!, /**, /*!), exact // SAFETY: notes, or
machine-readable // SPDX-License-Identifier: lines. All other added comments
violate no-new-prose-comments, including #[allow] justifications, license
prose headers, and commented-out code. Attributes and code are not comments.
"""
import argparse
import ast
import io
import re
import subprocess
import sys

RULE = ("no-new-prose-comments: only rustdoc (///, //!, /**, /*!), "
        "// SAFETY:, and // SPDX-License-Identifier: comments may be added")
ALLOWED = {"rustdoc", "block-rustdoc", "safety", "spdx"}
COVERED = ("src/", "crates/")
HUNK = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")
TOKEN = re.compile(
    r"//[^\n]*|/\*|(?:r|br|cr)(#*)\".*?\"\1|(?:b|c)?\"(?:\\.|[^\"\\])*\"|"
    r"(?:b)?'(?:\\(?:[nrt0\\'\"]|x[0-9A-Fa-f]{2}|u\{[0-9A-Fa-f_]+\})|[^'\\\n])'",
    re.DOTALL,
)
LABEL = {"line-comment": "plain line comment", "block-comment": "block comment"}

FAIL_DIFF = """diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,2 +1,3 @@
 fn keep() {}
+// prose added by the change.
 fn after() {}
"""

PASS_DIFF = """diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,13 @@
+// SPDX-License-Identifier: Apache-2.0
+//! Crate documentation is rustdoc.
 fn keep() {}
-// old prose that was removed.
+/// Public API documentation is rustdoc.
+/**
+ * Block rustdoc is documentation too.
+ */
+#[allow(dead_code)]
+fn documented() {
+    // SAFETY: the input pointer outlives the call.
+    unsafe { core::ptr::read(1 as *const u8) };
+}
 fn after() {}
diff --git a/tools/example.py b/tools/example.py
index 1111111..2222222 100644
--- a/tools/example.py
+++ b/tools/example.py
@@ -1 +1,2 @@
 print("ok")
+# prose in Python is outside the Rust scope.
"""

def covered(path):
    return path.endswith(".rs") and path.startswith(COVERED)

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
    for raw in text.splitlines():
        if line is not None:
            if raw.startswith("\\"):
                continue
            marker = raw[:1]
            if marker not in {"+", "-", " "}:
                raise ValueError(f"malformed unified diff line: {raw[:40]!r}")
            if marker == "-":
                old_left -= 1
            else:
                files.setdefault(path, []).append((line, marker == "+", raw[1:]))
                new_left -= 1
                line += 1
                if marker == " ":
                    old_left -= 1
            if old_left == 0 and new_left == 0:
                line = None
            continue
        if raw.startswith("diff --git "):
            path = None
            continue
        if raw.startswith("+++ "):
            path = None if raw[4:] == "/dev/null" else diff_path(raw[4:])
            continue
        match = HUNK.match(raw)
        if match:
            if path is None:
                raise ValueError("hunk has no target file header")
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
    for path, entries in parse_unified_diff(diff_text).items():
        added = [(number, text) for number, is_added, text in entries if is_added]
        if not added or not covered(path):
            continue
        kinds = rust_comment_kinds(head_text(head, path) if head else sparse_text(entries))
        for number, _ in added:
            bad = sorted(kinds.get(number, set()) - ALLOWED)
            if bad:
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

def self_test():
    failing = io.StringIO()
    passing = io.StringIO()
    fail_status = report(FAIL_DIFF, None, failing)
    pass_status = report(PASS_DIFF, None, passing)
    if fail_status != 1 or "src/lib.rs:2: new plain line comment" not in failing.getvalue():
        raise ValueError(f"fail fixture mismatch: status={fail_status} output={failing.getvalue()!r}")
    if pass_status != 0 or "no new prohibited" not in passing.getvalue():
        raise ValueError(f"pass fixture mismatch: status={pass_status} output={passing.getvalue()!r}")
    print("fail fixture output:")
    print(failing.getvalue(), end="")
    print("pass fixture output:")
    print(passing.getvalue(), end="")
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
