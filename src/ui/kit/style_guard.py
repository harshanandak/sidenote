"""Ratchet raw UI layout literals, direct rune_kit controls and Kit mutation.

Scope: every ``*.rs`` file under ``src/ui/`` except ``src/ui/kit/**`` and
``src/ui/theme.rs``. Test-only code is excluded: files named ``tests.rs`` or
``*_tests.rs``, files under a ``*_tests/`` directory, and items gated by
``#[cfg(test)]`` or ``#[cfg(all(test, ...))]`` (``#[cfg(not(test))]`` and
other configuration that can also be production code still counts).
Comments and string/char literals are blanked before counting.

Per file, three counts are compared with ``style_ratchet.json``:

- ``literals``: numeric literals passed to layout/style builder calls,
  matched as ``.name(<number>`` for padding, p, px, py, pt, pb, pl, pr,
  gap, radius, h, w, min_w, min_h, max_w, max_h, size, shadow, border,
  font_size and line_height.
- ``rune_kit``: direct rune_kit control use. Each item imported by a
  ``use rune_kit...;`` statement counts once (a grouped import counts per
  item, a glob counts once), plus each remaining ``rune_kit::`` path
  occurrence outside a ``use`` statement.
- ``kit_mut``: assignments to a Kit value's fields (``c``, ``ty``,
  ``radius``, ``motion``, ``elevation`` or ``glyph``), including chained
  sub-fields such as ``kit.radius.md = 7.0;``. Comparisons do not count.

Counts may only go down. The check fails if any count rises or a file
absent from the ratchet has a non-zero count. ``--update`` rewrites the
ratchet (dropping files that reach zero) but refuses to raise any existing
count, and refuses a new non-zero file, unless ``--allow-raise`` is
passed; raising a ratchet count requires owner sign-off. Creating the
ratchet for the first time with ``--update`` is the one exception.
"""
import argparse
import json
import re
import sys
from pathlib import Path

CATEGORIES = ("literals", "rune_kit", "kit_mut")
ZERO = {"literals": 0, "rune_kit": 0, "kit_mut": 0}
LITERAL_RE = re.compile(
    r"\.(?:padding|min_w|min_h|max_w|max_h|font_size|line_height|shadow|border|"
    r"radius|gap|px|py|pt|pb|pl|pr|size|h|w|p)"
    r"\s*\(\s*-?(?:0[xX][0-9a-fA-F_]+|\d[\d_]*(?:\.\d[\d_]*)?"
    r"(?:[eE][+-]?\d+)?|\.\d+)"
    r"(?:f32|f64|f16|i8|i16|i32|i64|i128|isize|u8|u16|u32|u64|u128|usize)?\b"
)
USE_RUNE_KIT_RE = re.compile(r"\buse\s+[^;]*\brune_kit\b[^;]*;", re.DOTALL)
RUNE_KIT_PATH_RE = re.compile(r"\brune_kit::")
KIT_MUT_RE = re.compile(
    r"\b[A-Za-z_]\w*(?:\s*\.\s*\w+)*\s*\.\s*"
    r"(?:radius|ty|c|motion|elevation|glyph)\b(?:\s*\.\s*\w+)*\s*"
    r"(?:\+=|-=|\*=|/=|=(?![=>]))"
)
RAW_STRING_RE = re.compile(r'(?:br|r)(#+)"')
CHAR_LIT_RE = re.compile(r"'(?:\\u\{[^{}]*\}|\\.|[^'\\\n])'")


def blank(chars, start, end):
    for index in range(start, end):
        if chars[index] != "\n":
            chars[index] = " "


def strip_comments_strings(text):
    chars = list(text)
    index = 0
    end = len(text)
    while index < end:
        if text.startswith("//", index):
            stop = text.find("\n", index)
            stop = end if stop < 0 else stop
            blank(chars, index, stop)
            index = stop
            continue
        if text.startswith("/*", index):
            depth = 1
            cursor = index + 2
            while cursor < end and depth:
                if text.startswith("/*", cursor):
                    depth += 1
                    cursor += 2
                elif text.startswith("*/", cursor):
                    depth -= 1
                    cursor += 2
                else:
                    cursor += 1
            blank(chars, index, cursor)
            index = cursor
            continue
        at_word = index == 0 or not (text[index - 1].isalnum() or text[index - 1] == "_")
        raw = RAW_STRING_RE.match(text, index) if at_word else None
        if raw:
            closing = '"' + raw.group(1)
            stop = text.find(closing, raw.end())
            stop = end if stop < 0 else stop + len(closing)
            blank(chars, index, stop)
            index = stop
            continue
        if text[index] == '"' or (text[index] in "bc" and at_word and index + 1 < end and text[index + 1] == '"'):
            cursor = index + 1 if text[index] == '"' else index + 2
            while cursor < end:
                if text[cursor] == "\\":
                    cursor += 2
                elif text[cursor] == '"':
                    cursor += 1
                    break
                else:
                    cursor += 1
            blank(chars, index, cursor)
            index = cursor
            continue
        char_lit = CHAR_LIT_RE.match(text, index)
        if char_lit:
            blank(chars, index, char_lit.end())
            index = char_lit.end()
            continue
        index += 1
    return "".join(chars)


def split_top_level(text):
    parts = []
    depth = 0
    start = 0
    for index, char in enumerate(text):
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth -= 1
        elif char == "," and depth == 0:
            parts.append(text[start:index])
            start = index + 1
    parts.append(text[start:])
    return parts


def is_test_cfg(inner):
    inner = inner.strip()
    if inner == "test":
        return True
    if inner.startswith("all(") and inner.endswith(")"):
        return any(arg.strip() == "test" for arg in split_top_level(inner[4:-1]))
    return False


def matching_brace_end(text, start):
    depth = 0
    for index in range(start, len(text)):
        if text[index] == "{":
            depth += 1
        elif text[index] == "}":
            depth -= 1
            if depth == 0:
                return index + 1
    return len(text)


def strip_leading_attributes(segment):
    segment = segment.strip()
    while segment.startswith("#["):
        depth = 0
        close = None
        for index, char in enumerate(segment):
            if char == "[":
                depth += 1
            elif char == "]":
                depth -= 1
                if depth == 0:
                    close = index
                    break
        if close is None:
            return segment
        segment = segment[close + 1:].strip()
    return segment


def segment_terminates_at_comma(segment):
    segment = strip_leading_attributes(segment)
    if segment.startswith("#["):
        return False
    segment = re.sub(r"^pub\s*(?:\([^)]*\))?\s*", "", segment)
    if re.match(r"[A-Za-z_]\w*\s*:(?![=:])", segment):
        return True
    return re.fullmatch(r"[A-Za-z_]\w*(?:\s*\((?:[^()]|\([^()]*\))*\))?", segment, re.DOTALL) is not None


def statement_end(text, pos):
    paren = bracket = brace = 0
    index = pos
    while index < len(text):
        char = text[index]
        if char == "(":
            paren += 1
        elif char == ")":
            paren = max(0, paren - 1)
        elif char == "[":
            bracket += 1
        elif char == "]":
            bracket = max(0, bracket - 1)
        elif char == "{":
            brace += 1
        elif char == "}":
            if brace == 0:
                return index
            brace -= 1
        elif char == ";" and paren == 0 and bracket == 0 and brace == 0:
            return index + 1
        index += 1
    return len(text)


def cfg_item_end(text, pos):
    paren = bracket = angle = 0
    index = pos
    while index < len(text):
        char = text[index]
        if char == "(":
            paren += 1
        elif char == ")":
            paren = max(0, paren - 1)
        elif char == "[":
            bracket += 1
        elif char == "]":
            bracket = max(0, bracket - 1)
        elif paren == 0 and bracket == 0:
            if char == "<":
                angle += 1
            elif char == ">" and angle > 0:
                angle -= 1
            elif angle == 0:
                if char == ";":
                    return index + 1
                if char == "," and segment_terminates_at_comma(text[pos:index]):
                    return index + 1
                if char == "{":
                    segment = strip_leading_attributes(text[pos:index])
                    if re.match(
                        r"(?:pub\s*(?:\([^)]*\))?\s*)?"
                        r"(?:(?:let|static)\b|const\b(?!\s+(?:async\s+|unsafe\s+)*fn\b))",
                        segment,
                    ):
                        return statement_end(text, pos)
                    return matching_brace_end(text, index)
                if char == "}":
                    return index
        index += 1
    return pos


def strip_cfg_test(text):
    chars = list(text)
    index = 0
    end = len(text)
    while index < end:
        start = text.find("#[", index)
        if start < 0:
            break
        depth = 0
        close = None
        for cursor in range(start + 1, end):
            if text[cursor] == "[":
                depth += 1
            elif text[cursor] == "]":
                depth -= 1
                if depth == 0:
                    close = cursor
                    break
        if close is None:
            break
        inner = text[start + 2:close].strip()
        match = re.match(r"cfg\s*\((.*)\)\s*$", inner, re.DOTALL)
        if match and is_test_cfg(match.group(1)):
            stop = cfg_item_end(text, close + 1)
            blank(chars, start, stop)
            index = stop
        else:
            index = close + 1
    return "".join(chars)


def is_rune_kit_path(path):
    path = path.strip()
    while path.startswith("::"):
        path = path[2:].strip()
    parts = []
    for part in path.split("::"):
        tokens = part.strip().split()
        parts.append(tokens[0] if tokens else "")
    return "rune_kit" in parts


def count_import_branch(branch, in_rune_kit):
    branch = branch.strip()
    while branch.startswith("::"):
        branch = branch[2:].strip()
    if branch.startswith("{"):
        end = matching_brace_end(branch, 0)
        inner = branch[1:end - 1]
        return sum(count_import_branch(item, in_rune_kit) for item in split_top_level(inner) if item.strip())
    brace_start = branch.find("{")
    if brace_start >= 0:
        nested = in_rune_kit or is_rune_kit_path(branch[:brace_start])
        end = matching_brace_end(branch, brace_start)
        inner = branch[brace_start + 1:end - 1]
        return sum(count_import_branch(item, nested) for item in split_top_level(inner) if item.strip())
    return 1 if in_rune_kit or is_rune_kit_path(branch) else 0


def count_import_items(statement):
    body = re.sub(r"^use\s+", "", statement.strip()).rstrip(";").strip()
    return count_import_branch(body, False)


def count_rune_kit(cleaned):
    chars = list(cleaned)
    total = 0
    for match in USE_RUNE_KIT_RE.finditer(cleaned):
        total += count_import_items(match.group(0))
        blank(chars, match.start(), match.end())
    total += len(RUNE_KIT_PATH_RE.findall("".join(chars)))
    return total


def count_source(text):
    cleaned = strip_cfg_test(strip_comments_strings(text))
    return {
        "literals": len(LITERAL_RE.findall(cleaned)),
        "rune_kit": count_rune_kit(cleaned),
        "kit_mut": len(KIT_MUT_RE.findall(cleaned)),
    }


def is_test_path(rel_to_ui):
    parts = rel_to_ui.parts
    filename = parts[-1]
    if filename == "tests.rs" or filename.endswith("_tests.rs"):
        return True
    return any(part.endswith("_tests") for part in parts[:-1])


def is_excluded_path(rel_posix):
    return rel_posix == "src/ui/theme.rs" or rel_posix.startswith("src/ui/kit/")


def scan(root):
    ui_dir = root / "src" / "ui"
    counts = {}
    scanned = 0
    for path in sorted(ui_dir.rglob("*.rs")):
        rel_posix = path.relative_to(root).as_posix()
        if is_excluded_path(rel_posix) or is_test_path(path.relative_to(ui_dir)):
            continue
        scanned += 1
        counts[rel_posix] = count_source(path.read_text(encoding="utf-8", errors="replace"))
    return counts, scanned


def totals(counts):
    return {category: sum(entry[category] for entry in counts.values()) for category in CATEGORIES}


def find_violations(current, ratchet):
    violations = []
    for path in sorted(set(current) | set(ratchet)):
        for category in CATEGORIES:
            old = ratchet.get(path, ZERO)[category]
            new = current.get(path, ZERO)[category]
            if new > old:
                violations.append((path, category, old, new))
    return violations


def update_raises(current, ratchet, ratchet_exists, allow_raise):
    if not ratchet_exists or allow_raise:
        return []
    return find_violations(current, ratchet)


def ratchet_from_current(current):
    return {
        path: dict(entry)
        for path, entry in sorted(current.items())
        if any(entry[category] > 0 for category in CATEGORIES)
    }


def validate_ratchet(data, path):
    if not isinstance(data, dict):
        raise ValueError(f"{path}: ratchet must be a JSON object")
    for rel, entry in data.items():
        if not isinstance(rel, str) or not isinstance(entry, dict):
            raise ValueError(f"{path}: invalid ratchet entry for {rel!r}")
        for category in CATEGORIES:
            value = entry.get(category)
            if type(value) is not int or value < 0:
                raise ValueError(f"{path}: {rel}: {category} must be a non-negative integer")


def load_ratchet(path):
    data = json.loads(path.read_text(encoding="utf-8"))
    validate_ratchet(data, path)
    return data


def format_totals(counts):
    summed = totals(counts)
    return (
        f"totals literals={summed['literals']} "
        f"rune_kit={summed['rune_kit']} kit_mut={summed['kit_mut']}"
    )


def self_test():
    combined = (
        "use rune_kit::{Kit, Button};\n"
        "fn f(k: &Kit, style: i32) {\n"
        "    let mut kit = k.clone();\n"
        "    kit.radius.md = 7.0;\n"
        "    kit.ty.ui = style;\n"
        "    let _ = rune_kit::TextInput::new();\n"
        "    let _ = el.h(28.0).px(10).gap(4);\n"
        '    let _ = ".h(999)";\n'
        "    // .w(999)\n"
        "}\n"
        "#[cfg(test)]\n"
        "mod tests { fn t() { let _ = el.h(999); let _ = rune_kit::Spinner::new(); } }\n"
    )
    checks = []
    def expect(name, actual, expected):
        if actual != expected:
            raise ValueError(f"{name}: expected {expected!r}, got {actual!r}")
        checks.append(name)

    expect("combined fixture", count_source(combined), {"literals": 3, "rune_kit": 3, "kit_mut": 2})

    cfg_fields = (
        "struct S { #[cfg(test)] test_x: i32, y: i32 }\n"
        "fn prod() { let _ = el.w(12); }\n"
        "#[cfg(not(test))]\n"
        "fn prod2() { let _ = el.w(34); }\n"
        "#[cfg(test)]\n"
        "use rune_kit::Spinner;\n"
    )
    expect("cfg field/not-test fixture", count_source(cfg_fields), {"literals": 2, "rune_kit": 0, "kit_mut": 0})

    cfg_let = (
        "fn prod() {\n"
        "    #[cfg(test)]\n"
        "    let detail = if flag { el.h(99) } else { el.h(88) };\n"
        "    let _ = el.h(7);\n"
        "}\n"
    )
    expect("cfg let fixture", count_source(cfg_let), {"literals": 1, "rune_kit": 0, "kit_mut": 0})

    root_grouped = "use {rune_kit::{Kit, TextInput}};\n"
    expect("root-grouped import fixture", count_source(root_grouped), {"literals": 0, "rune_kit": 2, "kit_mut": 0})

    leading_colons = "use ::rune_kit::{Kit, TextInput};\nuse ::rune_kit::Button;\n"
    expect("leading-colon import fixture", count_source(leading_colons), {"literals": 0, "rune_kit": 3, "kit_mut": 0})

    mixed_grouped = "use {rune_kit::Kit, std::vec::Vec};\n"
    expect("mixed grouped import fixture", count_source(mixed_grouped), {"literals": 0, "rune_kit": 1, "kit_mut": 0})

    cfg_attr_let = (
        "fn prod() {\n"
        "    #[cfg(test)]\n"
        "    #[allow(unused_variables)]\n"
        "    let detail = if flag { el.h(99) } else { el.h(88) };\n"
        "    let _ = el.h(7);\n"
        "}\n"
    )
    expect("cfg let with attribute fixture", count_source(cfg_attr_let), {"literals": 1, "rune_kit": 0, "kit_mut": 0})

    cfg_const_fn = (
        "#[cfg(test)]\n"
        "#[allow(dead_code)]\n"
        "const fn helper() -> i32 { let _ = el.h(999); 1 }\n"
        "#[cfg(test)]\n"
        "const unsafe fn helper_unsafe() -> i32 { let _ = el.h(888); 1 }\n"
        "#[cfg(test)]\n"
        "const async fn helper_async() -> i32 { let _ = el.h(777); 1 }\n"
        "fn prod() { let _ = el.h(7); }\n"
    )
    expect("cfg const fn fixture", count_source(cfg_const_fn), {"literals": 1, "rune_kit": 0, "kit_mut": 0})

    compare_only = (
        "fn f() { let _ = e.radius == 4.0; }\n"
        "fn g() { selected.c.bg_base = p.sel; }\n"
    )
    expect("comparison fixture", count_source(compare_only), {"literals": 0, "rune_kit": 0, "kit_mut": 1})

    current = {
        "src/ui/a.rs": {"literals": 5, "rune_kit": 0, "kit_mut": 1},
        "src/ui/b.rs": {"literals": 0, "rune_kit": 2, "kit_mut": 0},
    }
    ratchet = {"src/ui/a.rs": {"literals": 4, "rune_kit": 0, "kit_mut": 1}}
    expect(
        "rise and new-file violations",
        find_violations(current, ratchet),
        [("src/ui/a.rs", "literals", 4, 5), ("src/ui/b.rs", "rune_kit", 0, 2)],
    )
    lowered = {"src/ui/a.rs": {"literals": 1, "rune_kit": 0, "kit_mut": 0}}
    expect("lower counts pass", find_violations(lowered, ratchet), [])
    expect("update refuses a rise", len(update_raises(current, ratchet, True, False)), 2)
    expect("allow-raise permits a rise", update_raises(current, ratchet, True, True), [])
    expect("initial ratchet is allowed", update_raises(current, {}, False, False), [])
    expect("test file skip", is_test_path(Path("ask_switch_tests.rs")), True)
    expect("tests.rs skip", is_test_path(Path("hex/connection/tests.rs")), True)
    expect("stop_tests dir skip", is_test_path(Path("hex/connection/stop_tests/finishing.rs")), True)
    expect("production file kept", is_test_path(Path("tasks.rs")), False)
    expect("theme excluded", is_excluded_path("src/ui/theme.rs"), True)
    expect("kit excluded", is_excluded_path("src/ui/kit/tokens.rs"), True)
    expect("screen kept", is_excluded_path("src/ui/tasks.rs"), False)
    for name in checks:
        print(f"{name}: ok")
    print("style_guard self-test passed")


def find_root():
    by_file = Path(__file__).resolve().parents[3]
    cwd = Path.cwd()
    for candidate in (cwd, by_file):
        if (candidate / "src" / "ui").is_dir():
            return candidate
    return by_file


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--update", action="store_true", help="rewrite style_ratchet.json from the current tree")
    parser.add_argument(
        "--allow-raise",
        action="store_true",
        help="allow --update to raise ratchet counts (raising a count requires owner sign-off)",
    )
    parser.add_argument("--self-test", action="store_true", help="run inline fixture checks and exit")
    args = parser.parse_args()
    if args.self_test and (args.update or args.allow_raise):
        parser.error("--self-test does not take --update or --allow-raise")
    if args.allow_raise and not args.update:
        parser.error("--allow-raise only applies with --update")
    if args.self_test:
        try:
            self_test()
        except ValueError as error:
            print(f"style_guard self-test: {error}", file=sys.stderr)
            return 2
        return 0

    root = find_root()
    ratchet_path = root / "src" / "ui" / "kit" / "style_ratchet.json"
    ratchet_rel = "src/ui/kit/style_ratchet.json"
    try:
        current, scanned = scan(root)
        ratchet_exists = ratchet_path.is_file()
        ratchet = load_ratchet(ratchet_path) if ratchet_exists else {}
    except (OSError, UnicodeError, ValueError) as error:
        print(f"style_guard: {error}", file=sys.stderr)
        return 2

    print(f"style_guard: {format_totals(current)} ({scanned} files scanned)")
    if args.update:
        raises = update_raises(current, ratchet, ratchet_exists, args.allow_raise)
        if raises:
            for path, category, old, new in raises:
                print(f"{path}: {category} {old} -> {new}")
            print(
                "style_guard: refusing to raise ratchet counts; "
                "raising a count requires owner sign-off (re-run with --allow-raise only after that sign-off)",
                file=sys.stderr,
            )
            return 1
        if args.allow_raise and ratchet_exists and find_violations(current, ratchet):
            print("style_guard: warning: ratchet counts raised under --allow-raise; owner sign-off is required")
        new_ratchet = ratchet_from_current(current)
        try:
            ratchet_path.parent.mkdir(parents=True, exist_ok=True)
            ratchet_path.write_text(
                json.dumps(new_ratchet, indent=2, sort_keys=True) + "\n", encoding="utf-8", newline="\n"
            )
        except OSError as error:
            print(f"style_guard: {error}", file=sys.stderr)
            return 2
        label = "wrote" if ratchet_exists else "wrote initial"
        print(f"style_guard: {label} {ratchet_rel} ({len(new_ratchet)} files in ratchet)")
        return 0

    if not ratchet_exists:
        print(
            f"style_guard: {ratchet_rel} is missing; run python -I src/ui/kit/style_guard.py --update",
            file=sys.stderr,
        )
        return 2
    violations = find_violations(current, ratchet)
    if violations:
        for path, category, old, new in violations:
            print(f"{path}: {category} {old} -> {new}")
        print(f"style_guard: FAIL {len(violations)} ratchet violation(s); counts may only go down")
        return 1
    print(f"style_guard: PASS ({len(ratchet)} files in ratchet)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
