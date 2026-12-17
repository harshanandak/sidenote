"""Keep Hex port code separate from the app and UPSTREAM_MANIFEST.toml truthful.

Offline checks: port crates never import Sidenote's src/core or src/ui, every
file that says it was adapted from Hex is in the manifest, dependency pins match
the Cargo manifests, THIRD_PARTY_NOTICES.md names the same revisions, and
UPSTREAM_SYNC_STATE.toml is well formed.
"""
import argparse
from pathlib import Path
import re
import sys
import tomllib

MANIFEST = "UPSTREAM_MANIFEST.toml"
STATE = "UPSTREAM_SYNC_STATE.toml"
NOTICES = "THIRD_PARTY_NOTICES.md"
SHA = re.compile(r"[0-9a-f]{40}")
PORT_SENTENCE = re.compile(r"\b(?:Adapted|Ported) from Hex\s+`src/.*?(?:\.\s|$)")
HEX_PATH = re.compile(r"`(src/[^`]+\.rs)`")
COMMENT = re.compile(r"(?m)(?:^|(?<=\s))//.*$")
APP_IMPORT = re.compile(
    r"\bsidenote\s*::|\b(?:use|extern\s+crate)\s+(?:::)?sidenote\b|\bcrate\s*::\s*(?:core|ui)\b"
    r"|\bcrate\s*::\s*\{[^;]*?(?<![\w:])(?:core|ui)\b"
    r"|(?:#\[\s*path\s*=|\binclude(?:_str|_bytes)?!\s*\()[^\])]*\bsrc/(?:core|ui)\b"
)


def dependencies(table):
    """Yield (name, spec) from every dependency or patch table, at any depth."""
    for key, value in table.items():
        if not isinstance(value, dict):
            continue
        if key in ("dependencies", "dev-dependencies", "build-dependencies"):
            yield from value.items()
        elif key == "patch":
            for crates in value.values():
                yield from crates.items()
        else:
            yield from dependencies(value)


def check_imports(root, ports):
    for port in ports:
        for path in sorted((root / port).rglob("*.rs")):
            text = path.read_text(encoding="utf-8")
            code = COMMENT.sub(lambda match: " " * len(match[0]), text)
            for match in APP_IMPORT.finditer(code):
                line = code.count("\n", 0, match.start()) + 1
                yield f"{path.relative_to(root).as_posix()}:{line}: port code must not use Sidenote's src/core or src/ui"
        cargo = (root / port).parent / "Cargo.toml"
        for name, spec in dependencies(tomllib.loads(cargo.read_text(encoding="utf-8"))):
            if name == "sidenote" or isinstance(spec, dict) and spec.get("package") == "sidenote":
                yield f"{cargo.relative_to(root).as_posix()}: port crate must not depend on the sidenote app"


def check_files(root, manifest):
    ports = manifest["zones"]["port"]
    listed = {}
    for entry in manifest["files"]:
        local = entry["local"]
        if local in listed:
            yield f"{MANIFEST}: {local} is listed twice"
        listed[local] = {item.partition("@")[0] for item in entry["upstream"]}
        if not (root / local).is_file():
            yield f"{MANIFEST}: {local} does not exist"
        if not any(local.startswith(port + "/") for port in ports):
            yield f"{MANIFEST}: {local} is outside the port zone"
        if not entry["upstream"]:
            yield f"{MANIFEST}: {local} has no upstream path"
        shas = [item.partition("@")[2] for item in entry["upstream"] if "@" in item] + entry.get("ported", [])
        for sha in shas:
            if not SHA.fullmatch(sha):
                yield f"{MANIFEST}: {local}: {sha!r} is not a full commit SHA"
    for port in ports:
        for path in sorted((root / port).rglob("*.rs")):
            local = path.relative_to(root).as_posix()
            docs = " ".join(line[3:].strip() for line in path.read_text(encoding="utf-8").splitlines()
                            if line.startswith("//!"))
            for upstream in HEX_PATH.findall(" ".join(PORT_SENTENCE.findall(docs))):
                if upstream not in listed.get(local, ()):
                    yield f"{local}: header names Hex {upstream}, which {MANIFEST} does not map"


def check_pins(root, manifest):
    notices = (root / NOTICES).read_text(encoding="utf-8")
    hex_repo = manifest["repos"]["hex"]
    for text in (hex_repo["url"], hex_repo["base_sha"],
                 *(port.removesuffix("/src") for port in manifest["zones"]["port"])):
        if text not in notices:
            yield f"{NOTICES}: missing {text} from {MANIFEST}"
    cpp = manifest["repos"]["transcribe_cpp"]
    if f"{cpp['url']}/tree/{cpp['pinned_sha']}" not in notices:
        yield f"{NOTICES}: transcribe.cpp pin differs from {MANIFEST}"
    for key, repo in manifest["repos"].items():
        for field in ("base_sha", "pinned_sha"):
            if field in repo and not SHA.fullmatch(repo[field]):
                yield f"{MANIFEST}: {key}.{field} is not a full commit SHA"
        for cargo in repo.get("cargo", []):
            specs = dependencies(tomllib.loads((root / cargo).read_text(encoding="utf-8")))
            revs = {spec.get("rev") for _, spec in specs if isinstance(spec, dict)
                    and spec.get("git", "").removesuffix(".git") == repo["url"]}
            if revs != {repo["pinned_sha"]}:
                yield f"{cargo}: {key} pins {sorted(map(str, revs))} differ from {MANIFEST}"


def check_state(root):
    state = tomllib.loads((root / STATE).read_text(encoding="utf-8"))
    for sha in (state["cursor"], *state["commits"]):
        if not SHA.fullmatch(sha):
            yield f"{STATE}: {sha!r} is not a full commit SHA"
    for sha, row in state["commits"].items():
        if row.get("status") not in ("ported", "skipped") or not row.get("note") or not isinstance(row.get("pr"), int):
            yield f"{STATE}: {sha} needs a pr, a ported or skipped status, and a note"


def check(root):
    manifest = tomllib.loads((root / MANIFEST).read_text(encoding="utf-8"))
    missing = [f"{MANIFEST}: zone path {path} does not exist"
               for paths in manifest["zones"].values() for path in paths if not (root / path).is_dir()]
    if missing:
        return missing
    return [*check_imports(root, manifest["zones"]["port"]),
            *check_files(root, manifest), *check_pins(root, manifest), *check_state(root)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", nargs="?", type=Path, default=Path(__file__).resolve().parents[1])
    problems = check(parser.parse_args().root)
    for problem in problems:
        print(problem, file=sys.stderr)
    if not problems:
        print("upstream seam: ok")
    return bool(problems)


if __name__ == "__main__":
    sys.exit(main())
