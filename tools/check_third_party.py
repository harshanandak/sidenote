#!/usr/bin/env python3
"""Check that THIRD_PARTY.md matches the locked Cargo.lock dependency inventory."""

from __future__ import annotations

import argparse
from collections import Counter
from pathlib import Path
import re
import sys
import tempfile
import tomllib

REPO_ROOT = Path(__file__).resolve().parents[1]
SECTION_HEADING = "## Locked Cargo inventory"
ROW_RE = re.compile(r"^\|\s*([^|]+?)\s*\|\s*([^|]+?)\s*\|\s*([^|]+?)\s*\|\s*([^|]+?)\s*\|$")
COUNT_RE = re.compile(r"This\s+lists\s+all\s+(\d+)\s+dependency\s+package\s+versions")


def workspace_package_names(root: Path) -> set[str]:
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    names: set[str] = set()
    if "package" in manifest and "name" in manifest["package"]:
        names.add(manifest["package"]["name"])
    for member in manifest.get("workspace", {}).get("members", []):
        member_manifest = tomllib.loads((root / member / "Cargo.toml").read_text(encoding="utf-8"))
        if "package" in member_manifest and "name" in member_manifest["package"]:
            names.add(member_manifest["package"]["name"])
    return names


def lockfile_packages(lock_path: Path, workspace_names: set[str]) -> Counter[tuple[str, str]]:
    data = tomllib.loads(lock_path.read_text(encoding="utf-8"))
    counts: Counter[tuple[str, str]] = Counter()
    for pkg in data.get("package", []):
        name = pkg["name"]
        version = pkg["version"]
        if "source" not in pkg and name in workspace_names:
            continue
        counts[(name, version)] += 1
    return counts


def parse_third_party(md_path: Path) -> tuple[Counter[tuple[str, str]], int | None]:
    text = md_path.read_text(encoding="utf-8")
    _, sep, after = text.partition(SECTION_HEADING)
    if not sep:
        raise ValueError(f"{md_path}: missing section heading '{SECTION_HEADING}'")
    count_match = COUNT_RE.search(after)
    declared_count = int(count_match.group(1)) if count_match else None

    rows: Counter[tuple[str, str]] = Counter()
    in_table = False
    for line in after.splitlines():
        if line.startswith("## "):
            break
        match = ROW_RE.match(line.strip())
        if not match:
            if in_table:
                break
            continue
        pkg, version = match.group(1), match.group(2)
        if pkg == "Package" and version == "Version":
            in_table = True
            continue
        if set(pkg) <= {"-"} and set(version) <= {"-"}:
            continue
        in_table = True
        rows[(pkg, version)] += 1
    return rows, declared_count


def find_drift(
    lock_counts: Counter[tuple[str, str]],
    doc_counts: Counter[tuple[str, str]],
    declared_count: int | None,
) -> list[str]:
    errors: list[str] = []

    duplicates = sorted(k for k, v in doc_counts.items() if v > 1)
    if duplicates:
        errors.append("Duplicate rows in THIRD_PARTY.md:")
        for name, version in duplicates:
            errors.append(f"  = {name} {version} (x{doc_counts[(name, version)]})")

    missing = sorted(set(lock_counts) - set(doc_counts))
    stale = sorted(set(doc_counts) - set(lock_counts))

    if missing:
        errors.append(f"Missing from THIRD_PARTY.md ({len(missing)}):")
        for name, version in missing:
            errors.append(f"  + {name} {version}")

    if stale:
        errors.append(f"Stale in THIRD_PARTY.md ({len(stale)}):")
        for name, version in stale:
            errors.append(f"  - {name} {version}")

    expected_total = sum(lock_counts.values())
    if declared_count is None:
        errors.append(
            "Missing declared count sentence in THIRD_PARTY.md "
            "(expected 'This lists all <N> dependency package versions')"
        )
    elif declared_count != expected_total:
        errors.append(
            f"Declared count mismatch: THIRD_PARTY.md prose says {declared_count}, "
            f"Cargo.lock has {expected_total} dependency package versions"
        )

    return errors


def check_repo(root: Path, doc_path: Path | None = None, lock_path: Path | None = None) -> list[str]:
    ws_names = workspace_package_names(root)
    lock_counts = lockfile_packages(lock_path or (root / "Cargo.lock"), ws_names)
    doc_counts, declared_count = parse_third_party(doc_path or (root / "THIRD_PARTY.md"))
    return find_drift(lock_counts, doc_counts, declared_count)


def self_test() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "crates" / "app-core").mkdir(parents=True)
        (root / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["crates/app-core"]\n'
            'exclude = ["vendor/vendored"]\n\n'
            '[package]\nname = "app"\nversion = "0.1.0"\n',
            encoding="utf-8",
        )
        (root / "crates" / "app-core" / "Cargo.toml").write_text(
            '[package]\nname = "app-core"\nversion = "0.1.0"\n',
            encoding="utf-8",
        )
        lock = root / "Cargo.lock"
        lock.write_text(
            '[[package]]\nname = "app"\nversion = "0.1.0"\n\n'
            '[[package]]\nname = "app-core"\nversion = "0.1.0"\n\n'
            '[[package]]\nname = "vendored"\nversion = "0.2.0"\n\n'
            '[[package]]\nname = "alpha"\nversion = "1.0.0"\nsource = "registry+https://example.invalid"\n\n'
            '[[package]]\nname = "beta"\nversion = "2.1.0"\nsource = "registry+https://example.invalid"\n',
            encoding="utf-8",
        )

        def write_doc(body_rows: list[str], declared: int | None = 3, *, wrapped: bool = False) -> Path:
            doc = root / "THIRD_PARTY.md"
            if declared is None:
                prose = "Excluding workspace packages."
            elif wrapped:
                prose = f"This lists all {declared} dependency\npackage versions, excluding workspace packages."
            else:
                prose = f"This lists all {declared} dependency package versions, excluding workspace packages."
            lines = [
                "# Third-party notices",
                "",
                SECTION_HEADING,
                "",
                prose,
                "",
                "| Package | Version | Declared licence | Screen |",
                "| --- | --- | --- | --- |",
                *body_rows,
                "",
                "## Other",
            ]
            doc.write_text("\n".join(lines) + "\n", encoding="utf-8")
            return doc

        good_rows = [
            "| alpha | 1.0.0 | MIT | Compatible permissive option |",
            "| beta | 2.1.0 | Apache-2.0 | Compatible permissive option |",
            "| vendored | 0.2.0 | MIT OR Apache-2.0 | Compatible permissive option |",
        ]
        assert check_repo(root, write_doc(good_rows)) == []

        missing_err = check_repo(root, write_doc(good_rows[:2]))
        assert any("vendored 0.2.0" in line for line in missing_err), missing_err

        wrong_ver_rows = [
            good_rows[0],
            "| beta | 2.0.0 | Apache-2.0 | Compatible permissive option |",
            good_rows[2],
        ]
        ver_err = check_repo(root, write_doc(wrong_ver_rows))
        assert any("+ beta 2.1.0" in line for line in ver_err), ver_err
        assert any("- beta 2.0.0" in line for line in ver_err), ver_err

        stale_err = check_repo(
            root,
            write_doc([*good_rows, "| extra | 0.1.0 | MIT | Compatible permissive option |"]),
        )
        assert any("- extra 0.1.0" in line for line in stale_err), stale_err

        dup_err = check_repo(root, write_doc([*good_rows, good_rows[0]]))
        assert any("Duplicate rows" in line for line in dup_err), dup_err

        count_err = check_repo(root, write_doc(good_rows, declared=2))
        assert any("Declared count mismatch" in line for line in count_err), count_err

        assert check_repo(root, write_doc(good_rows, declared=3, wrapped=True)) == []

        wrapped_err = check_repo(root, write_doc(good_rows, declared=2, wrapped=True))
        assert any("Declared count mismatch" in line for line in wrapped_err), wrapped_err

        missing_count_err = check_repo(root, write_doc(good_rows, declared=None))
        assert any("Missing declared count sentence" in line for line in missing_count_err), missing_count_err

    print("THIRD_PARTY.md drift check self-test passed")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="run built-in self-tests")
    parser.add_argument("--root", type=Path, default=REPO_ROOT, help="repository root")
    parser.add_argument("--doc", type=Path, default=None, help="override THIRD_PARTY.md path")
    parser.add_argument("--lock", type=Path, default=None, help="override Cargo.lock path")
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test()

    errors = check_repo(args.root, doc_path=args.doc, lock_path=args.lock)
    if errors:
        for line in errors:
            print(line, file=sys.stderr)
        return 1

    ws_names = workspace_package_names(args.root)
    lock_counts = lockfile_packages(args.lock or (args.root / "Cargo.lock"), ws_names)
    print(f"THIRD_PARTY.md matches Cargo.lock ({sum(lock_counts.values())} dependency package versions).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
