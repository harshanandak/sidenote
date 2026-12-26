"""Check that tools/local_build.ps1 agrees with hex_engine::PROTOCOL."""

from pathlib import Path
import re
import sys

RUST_SOURCE = Path("src/hex_engine.rs")
WRAPPER_SOURCE = Path("tools/local_build.ps1")
RUST_PATTERN = re.compile(r"(?m)^[ \t]*pub const PROTOCOL:[ \t]*u64[ \t]*=[ \t]*(\d+)[ \t]*;[ \t]*$")
WRAPPER_PATTERN = re.compile(r"(?m)^[ \t]*\$HexProtocol[ \t]*=[ \t]*(\d+)[ \t]*$")
WRAPPER_USE = re.compile(r"\$status\.protocol\s+-eq\s+\$HexProtocol\b")
WRAPPER_LITERAL_USE = re.compile(r"\$status\.protocol\s+-eq\s+\d+\b")


def extract_unique(pattern, text, label):
    matches = pattern.findall(text)
    if len(matches) != 1:
        raise ValueError(
            f"expected one {label} definition to compare {RUST_SOURCE.as_posix()} "
            f"and {WRAPPER_SOURCE.as_posix()}, found {len(matches)}"
        )
    return int(matches[0])


def check_texts(rust_text, wrapper_text):
    rust_protocol = extract_unique(RUST_PATTERN, rust_text, f"PROTOCOL in {RUST_SOURCE.as_posix()}")
    wrapper_protocol = extract_unique(
        WRAPPER_PATTERN, wrapper_text, f"$HexProtocol in {WRAPPER_SOURCE.as_posix()}"
    )
    if WRAPPER_LITERAL_USE.search(wrapper_text):
        raise ValueError(
            f"{WRAPPER_SOURCE.as_posix()} compares $status.protocol against a literal instead of "
            f"$HexProtocol (matched against {RUST_SOURCE.as_posix()})"
        )
    if not WRAPPER_USE.search(wrapper_text):
        raise ValueError(
            f"{WRAPPER_SOURCE.as_posix()} does not compare $status.protocol against $HexProtocol "
            f"(matched against {RUST_SOURCE.as_posix()})"
        )
    if rust_protocol != wrapper_protocol:
        raise ValueError(
            f"Hex protocol mismatch: {RUST_SOURCE.as_posix()} has PROTOCOL = {rust_protocol}, "
            f"but {WRAPPER_SOURCE.as_posix()} has $HexProtocol = {wrapper_protocol}"
        )
    return rust_protocol


def read_sources(root):
    rust_text = (root / RUST_SOURCE).read_text(encoding="utf-8-sig")
    wrapper_text = (root / WRAPPER_SOURCE).read_text(encoding="utf-8-sig")
    return rust_text, wrapper_text


def expect_failure(rust_text, wrapper_text, case, *required_parts):
    try:
        check_texts(rust_text, wrapper_text)
    except ValueError as error:
        message = str(error)
        for part in (RUST_SOURCE.as_posix(), WRAPPER_SOURCE.as_posix(), *required_parts):
            if part not in message:
                raise AssertionError(f"{case}: error {message!r} missing {part!r}")
    else:
        raise AssertionError(f"{case}: check unexpectedly passed")


def self_test(root):
    rust_text, wrapper_text = read_sources(root)
    protocol = check_texts(rust_text, wrapper_text)
    other = protocol + 1

    expect_failure(
        rust_text,
        WRAPPER_PATTERN.sub(f"$HexProtocol = {other}", wrapper_text, count=1),
        "wrapper value changed",
        str(protocol),
        str(other),
    )
    expect_failure(
        RUST_PATTERN.sub(f"pub const PROTOCOL: u64 = {other};", rust_text, count=1),
        wrapper_text,
        "Rust constant changed",
        str(other),
        str(protocol),
    )
    expect_failure(
        RUST_PATTERN.sub("", rust_text, count=1),
        wrapper_text,
        "Rust constant missing",
        "PROTOCOL",
    )
    expect_failure(
        rust_text,
        WRAPPER_PATTERN.sub("", wrapper_text, count=1),
        "wrapper value missing",
        "$HexProtocol",
    )
    expect_failure(
        rust_text + f"\npub const PROTOCOL: u64 = {protocol};\n",
        wrapper_text,
        "Rust constant duplicated",
        "found 2",
    )
    expect_failure(
        rust_text,
        wrapper_text + f"\n$HexProtocol = {protocol}\n",
        "wrapper value duplicated",
        "found 2",
    )
    expect_failure(
        rust_text,
        WRAPPER_USE.sub(f"$status.protocol -eq {other}", wrapper_text, count=1),
        "wrapper literal comparison",
        "literal",
    )
    expect_failure(
        rust_text,
        WRAPPER_USE.sub("$true", wrapper_text, count=1),
        "wrapper comparison removed",
        "does not compare",
    )
    print(f"Hex protocol check self-test passed (protocol {protocol})")


def main():
    args = sys.argv[1:]
    root = Path.cwd()
    if args == ["--self-test"]:
        self_test(root)
        return 0
    if args:
        sys.stderr.write("Usage: check_hex_protocol.py [--self-test]\n")
        return 2
    try:
        rust_text, wrapper_text = read_sources(root)
        protocol = check_texts(rust_text, wrapper_text)
    except (OSError, ValueError) as error:
        sys.stderr.write(f"hex protocol check: {error}\n")
        return 1
    print(f"Hex protocol matches ({protocol}): {RUST_SOURCE.as_posix()} and {WRAPPER_SOURCE.as_posix()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
