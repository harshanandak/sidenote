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
ASR_SECTION_HEADING = "## Speech engine Cargo inventory"
ASR_SUBDIR = Path("crates") / "sidenote-asr"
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


def parse_third_party(
    md_path: Path,
    section_heading: str = SECTION_HEADING,
) -> tuple[Counter[tuple[str, str]], int | None]:
    text = md_path.read_text(encoding="utf-8")
    _, sep, after = text.partition(section_heading)
    if not sep:
        raise ValueError(f"{md_path}: missing section heading '{section_heading}'")
    section_body = after.split("\n## ", 1)[0]
    count_match = COUNT_RE.search(section_body)
    declared_count = int(count_match.group(1)) if count_match else None

    rows: Counter[tuple[str, str]] = Counter()
    in_table = False
    for line in section_body.splitlines():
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
    *,
    section_heading: str = SECTION_HEADING,
    lock_label: str = "Cargo.lock",
) -> list[str]:
    errors: list[str] = []
    prefix = "" if section_heading == SECTION_HEADING else f"[{section_heading}] "

    duplicates = sorted(k for k, v in doc_counts.items() if v > 1)
    if duplicates:
        errors.append(f"{prefix}Duplicate rows in THIRD_PARTY.md:")
        for name, version in duplicates:
            errors.append(f"  = {name} {version} (x{doc_counts[(name, version)]})")

    missing = sorted(set(lock_counts) - set(doc_counts))
    stale = sorted(set(doc_counts) - set(lock_counts))

    if missing:
        errors.append(f"{prefix}Missing from THIRD_PARTY.md ({len(missing)}):")
        for name, version in missing:
            errors.append(f"  + {name} {version}")

    if stale:
        errors.append(f"{prefix}Stale in THIRD_PARTY.md ({len(stale)}):")
        for name, version in stale:
            errors.append(f"  - {name} {version}")

    expected_total = sum(lock_counts.values())
    if declared_count is None:
        errors.append(
            f"{prefix}Missing declared count sentence in THIRD_PARTY.md "
            "(expected 'This lists all <N> dependency package versions')"
        )
    elif declared_count != expected_total:
        errors.append(
            f"{prefix}Declared count mismatch: THIRD_PARTY.md prose says {declared_count}, "
            f"{lock_label} has {expected_total} dependency package versions"
        )

    return errors


def check_repo(
    root: Path,
    doc_path: Path | None = None,
    lock_path: Path | None = None,
    asr_lock_path: Path | None = None,
    *,
    check_asr: bool = True,
) -> list[str]:
    doc = doc_path or (root / "THIRD_PARTY.md")
    ws_names = workspace_package_names(root)
    lock_counts = lockfile_packages(lock_path or (root / "Cargo.lock"), ws_names)
    doc_counts, declared_count = parse_third_party(doc, SECTION_HEADING)
    errors = find_drift(lock_counts, doc_counts, declared_count)

    if check_asr:
        resolved_asr_lock = asr_lock_path or (root / ASR_SUBDIR / "Cargo.lock")
        if not resolved_asr_lock.exists():
            errors.append(f"Missing speech engine lockfile: {resolved_asr_lock}")
        else:
            asr_ws_names = ws_names | workspace_package_names(root / ASR_SUBDIR)
            asr_lock_counts = lockfile_packages(resolved_asr_lock, asr_ws_names)
            shared_keys = set(lock_counts) & set(asr_lock_counts)
            expected_asr = Counter(
                {k: v for k, v in asr_lock_counts.items() if k not in lock_counts}
            )
            try:
                asr_doc_counts, asr_declared = parse_third_party(doc, ASR_SECTION_HEADING)
            except ValueError as exc:
                errors.append(str(exc))
            else:
                errors.extend(
                    find_drift(
                        expected_asr,
                        asr_doc_counts,
                        asr_declared,
                        section_heading=ASR_SECTION_HEADING,
                        lock_label=f"{ASR_SUBDIR.as_posix()}/Cargo.lock",
                    )
                )
                duplicated_across_tables = sorted(shared_keys & set(asr_doc_counts))
                if duplicated_across_tables:
                    errors.append(
                        f"[{ASR_SECTION_HEADING}] Shared packages in both lockfiles "
                        f"must appear only in '{SECTION_HEADING}':"
                    )
                    for name, version in duplicated_across_tables:
                        errors.append(f"  ! {name} {version}")

    return errors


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
        assert check_repo(root, write_doc(good_rows), check_asr=False) == []

        missing_err = check_repo(root, write_doc(good_rows[:2]), check_asr=False)
        assert any("vendored 0.2.0" in line for line in missing_err), missing_err

        wrong_ver_rows = [
            good_rows[0],
            "| beta | 2.0.0 | Apache-2.0 | Compatible permissive option |",
            good_rows[2],
        ]
        ver_err = check_repo(root, write_doc(wrong_ver_rows), check_asr=False)
        assert any("+ beta 2.1.0" in line for line in ver_err), ver_err
        assert any("- beta 2.0.0" in line for line in ver_err), ver_err

        stale_err = check_repo(
            root,
            write_doc([*good_rows, "| extra | 0.1.0 | MIT | Compatible permissive option |"]),
            check_asr=False,
        )
        assert any("- extra 0.1.0" in line for line in stale_err), stale_err

        dup_err = check_repo(root, write_doc([*good_rows, good_rows[0]]), check_asr=False)
        assert any("Duplicate rows" in line for line in dup_err), dup_err

        count_err = check_repo(root, write_doc(good_rows, declared=2), check_asr=False)
        assert any("Declared count mismatch" in line for line in count_err), count_err

        assert check_repo(root, write_doc(good_rows, declared=3, wrapped=True), check_asr=False) == []

        wrapped_err = check_repo(root, write_doc(good_rows, declared=2, wrapped=True), check_asr=False)
        assert any("Declared count mismatch" in line for line in wrapped_err), wrapped_err

        missing_count_err = check_repo(root, write_doc(good_rows, declared=None), check_asr=False)
        assert any("Missing declared count sentence" in line for line in missing_count_err), missing_count_err

        # Speech engine lockfile checks
        missing_asr_lock_err = check_repo(root, write_doc(good_rows))
        assert any("Missing speech engine lockfile" in line for line in missing_asr_lock_err), missing_asr_lock_err

        asr_dir = root / ASR_SUBDIR
        asr_dir.mkdir(parents=True)
        (asr_dir / "Cargo.toml").write_text(
            '[workspace]\n\n[package]\nname = "asr-bin"\nversion = "0.1.0"\n',
            encoding="utf-8",
        )
        (asr_dir / "Cargo.lock").write_text(
            '[[package]]\nname = "asr-bin"\nversion = "0.1.0"\n\n'
            '[[package]]\nname = "app-core"\nversion = "0.1.0"\n\n'
            '[[package]]\nname = "alpha"\nversion = "1.0.0"\nsource = "registry+https://example.invalid"\n\n'
            '[[package]]\nname = "gamma"\nversion = "0.3.0"\nsource = "registry+https://example.invalid"\n\n'
            '[[package]]\nname = "delta"\nversion = "0.4.0"\nsource = "registry+https://example.invalid"\n',
            encoding="utf-8",
        )

        def write_doc_with_asr(
            asr_rows: list[str] | None,
            asr_declared: int | None = 2,
        ) -> Path:
            doc = root / "THIRD_PARTY.md"
            lines = [
                "# Third-party notices",
                "",
                SECTION_HEADING,
                "",
                "This lists all 3 dependency package versions, excluding workspace packages.",
                "",
                "| Package | Version | Declared licence | Screen |",
                "| --- | --- | --- | --- |",
                *good_rows,
                "",
            ]
            if asr_rows is not None:
                prose = (
                    "Excluding workspace packages."
                    if asr_declared is None
                    else f"This lists all {asr_declared} dependency package versions not in Cargo.lock."
                )
                lines.extend([
                    ASR_SECTION_HEADING,
                    "",
                    prose,
                    "",
                    "| Package | Version | Declared licence | Screen |",
                    "| --- | --- | --- | --- |",
                    *asr_rows,
                    "",
                ])
            lines.append("## Other")
            doc.write_text("\n".join(lines) + "\n", encoding="utf-8")
            return doc

        good_asr_rows = [
            "| delta | 0.4.0 | MIT | Compatible permissive option |",
            "| gamma | 0.3.0 | Apache-2.0 | Compatible permissive option |",
        ]
        assert check_repo(root, write_doc_with_asr(good_asr_rows)) == []

        asr_missing_sec_err = check_repo(root, write_doc_with_asr(None))
        assert any(ASR_SECTION_HEADING in line for line in asr_missing_sec_err), asr_missing_sec_err

        asr_missing_row_err = check_repo(root, write_doc_with_asr(good_asr_rows[:1]))
        assert any("+ gamma 0.3.0" in line for line in asr_missing_row_err), asr_missing_row_err

        asr_stale_row_err = check_repo(
            root,
            write_doc_with_asr([*good_asr_rows, "| omega | 0.9.0 | MIT | Compatible permissive option |"]),
        )
        assert any("- omega 0.9.0" in line for line in asr_stale_row_err), asr_stale_row_err

        asr_dup_row_err = check_repo(root, write_doc_with_asr([*good_asr_rows, good_asr_rows[0]]))
        assert any("Duplicate rows" in line for line in asr_dup_row_err), asr_dup_row_err

        asr_count_err = check_repo(root, write_doc_with_asr(good_asr_rows, asr_declared=1))
        assert any("Declared count mismatch" in line for line in asr_count_err), asr_count_err

        asr_missing_count_err = check_repo(root, write_doc_with_asr(good_asr_rows, asr_declared=None))
        assert any("Missing declared count sentence" in line for line in asr_missing_count_err), asr_missing_count_err

        asr_shared_err = check_repo(
            root,
            write_doc_with_asr([*good_asr_rows, good_rows[0]]),
        )
        assert any("must appear only in" in line for line in asr_shared_err), asr_shared_err
        assert any("alpha 1.0.0" in line for line in asr_shared_err), asr_shared_err

    print("THIRD_PARTY.md drift check self-test passed")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="run built-in self-tests")
    parser.add_argument("--root", type=Path, default=REPO_ROOT, help="repository root")
    parser.add_argument("--doc", type=Path, default=None, help="override THIRD_PARTY.md path")
    parser.add_argument("--lock", type=Path, default=None, help="override Cargo.lock path")
    parser.add_argument(
        "--asr-lock",
        type=Path,
        default=None,
        help="override crates/sidenote-asr/Cargo.lock path",
    )
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test()

    errors = check_repo(
        args.root,
        doc_path=args.doc,
        lock_path=args.lock,
        asr_lock_path=args.asr_lock,
    )
    if errors:
        for line in errors:
            print(line, file=sys.stderr)
        return 1

    ws_names = workspace_package_names(args.root)
    lock_counts = lockfile_packages(args.lock or (args.root / "Cargo.lock"), ws_names)
    resolved_asr_lock = args.asr_lock or (args.root / ASR_SUBDIR / "Cargo.lock")
    if args.asr_lock is not None or resolved_asr_lock.exists():
        asr_ws_names = ws_names | workspace_package_names(args.root / ASR_SUBDIR)
        asr_lock_counts = lockfile_packages(resolved_asr_lock, asr_ws_names)
        asr_extra = sum(v for k, v in asr_lock_counts.items() if k not in lock_counts)
        print(
            f"THIRD_PARTY.md matches Cargo.lock ({sum(lock_counts.values())} dependency package versions) "
            f"and {ASR_SUBDIR.as_posix()}/Cargo.lock ({asr_extra} additional dependency package versions)."
        )
    else:
        print(f"THIRD_PARTY.md matches Cargo.lock ({sum(lock_counts.values())} dependency package versions).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
