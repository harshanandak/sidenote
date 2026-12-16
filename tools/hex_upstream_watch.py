"""Report what Hex and transcribe.cpp changed since the revisions Sidenote ported.

Reads UPSTREAM_MANIFEST.toml and UPSTREAM_SYNC_STATE.toml and prints a Markdown digest: unported commits per
ported file, new commits in Hex's watched folders, and commits between Sidenote's
transcribe.cpp pin and the one Hex uses. --patches DIR also writes each file's
upstream diff. Upstream is fetched into a temporary folder, or into --cache DIR.
"""
import argparse
from fnmatch import fnmatch
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
MANIFEST, STATE = "UPSTREAM_MANIFEST.toml", "UPSTREAM_SYNC_STATE.toml"
CPP_PIN = re.compile(r'^transcribe-cpp\s*=\s*\{[^}\n]*\brev\s*=\s*"([0-9a-f]{40})"', re.MULTILINE)


def load(root, name):
    return tomllib.loads((root / name).read_text(encoding="utf-8"))


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], check=True, stdout=subprocess.PIPE,
                          encoding="utf-8", errors="replace").stdout


def fetch(url, folder):
    """Clone without file contents; Git downloads the few blobs a diff needs."""
    if folder.exists():
        git(folder, "fetch", "--quiet", "--prune", "origin", "+refs/heads/*:refs/heads/*")
    else:
        subprocess.run(["git", "clone", "--quiet", "--bare", "--filter=blob:none", url, str(folder)], check=True)
    return folder


def ignored(path, patterns):
    return any(fnmatch(path.lower(), pattern.lower()) for pattern in patterns)


def commits(repo, old, new, paths=(), ignore=()):
    """Commits in old..new, newest first, that touch a path that is not ignored."""
    log = git(repo, "log", "--no-merges", "--format=%x01%H%x00%s", "--name-only", f"{old}..{new}", "--", *paths)
    found = []
    for record in log.split("\x01")[1:]:
        head, *names = record.strip().splitlines()
        sha, subject = head.split("\0", 1)
        if any(name and not ignored(name, ignore) for name in names):
            found.append((sha, subject))
    return found


def decided_commits(repo, recorded):
    """Recorded commits, plus every commit inside a recorded merge."""
    decided = set(recorded)
    if decided:
        for merge in git(repo, "rev-list", "--no-walk", "--merges", *sorted(decided)).split():
            decided.update(git(repo, "rev-list", f"{merge}^1..{merge}").split())
    return decided


def commit_lines(url, found):
    return [f"- [{sha[:9]}]({url}/commit/{sha}) {subject}" for sha, subject in found]


def file_section(repo, hex_repo, entry, head, patches, decided):
    lines, ported = [], {*entry.get("ported", []), *decided}
    for item in entry["upstream"]:
        path, _, base = item.partition("@")
        base = base or hex_repo["base_sha"]
        if ignored(path, hex_repo["ignore"]):
            continue
        pending = [commit for commit in commits(repo, base, head, [path]) if commit[0] not in ported]
        if not pending:
            continue
        stat = git(repo, "diff", "--shortstat", base, head, "--", path).strip() or "no net change"
        lines += ["", f"`{path}` since {base[:9]}: {stat}", "", *commit_lines(hex_repo["url"], pending)]
        if patches:
            target = patches / f"{Path(entry['local']).stem}--{path.replace('/', '-')}.patch"
            target.write_text(git(repo, "diff", base, head, "--", path), encoding="utf-8", newline="\n")
            lines += ["", f"Patch: `{target.as_posix()}`"]
    return ["", f"### {entry['local']}", *lines] if lines else []


def digest(manifest, state, hex_dir, cpp_dir, patches=None):
    hex_repo, cpp = manifest["repos"]["hex"], manifest["repos"]["transcribe_cpp"]
    head = git(hex_dir, "rev-parse", hex_repo["branch"]).strip()
    decided = decided_commits(hex_dir, state["commits"])
    out = ["# Upstream digest", "", f"Hex `{hex_repo['branch']}` is at {head[:9]}.", "",
           "## Ported files with upstream changes"]
    sections = [file_section(hex_dir, hex_repo, entry, head, patches, decided) for entry in manifest["files"]]
    out += [line for section in sections for line in section] or ["", "None."]

    reviewed = state["cursor"]
    fresh = [commit for commit in commits(hex_dir, reviewed, head, hex_repo["watch"], hex_repo["ignore"])
             if commit[0] not in decided]
    out += ["", f"## New commits in watched folders since {reviewed[:9]}", "",
            *(commit_lines(hex_repo["url"], fresh) or ["None."])]

    pin = CPP_PIN.search(git(hex_dir, "show", f"{head}:Cargo.toml"))
    if pin is None:
        raise SystemExit("Hex's Cargo.toml no longer pins transcribe-cpp by revision; update CPP_PIN")
    ours, theirs = cpp["pinned_sha"], pin[1]
    found = commits(cpp_dir, ours, theirs, ignore=cpp["ignore"])
    out += ["", "## transcribe.cpp", "", f"Sidenote pins {ours[:9]}; Hex pins {theirs[:9]}.", "",
            *(commit_lines(cpp["url"], found) or ["No relevant commits between them."])]
    return "\n".join(out) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, help="keep the upstream clones here between runs")
    parser.add_argument("--patches", type=Path, help="write one upstream diff per changed file here")
    args = parser.parse_args()
    manifest, state = load(ROOT, MANIFEST), load(ROOT, STATE)
    if args.patches:
        args.patches.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as temporary:
        cache = args.cache or Path(temporary)
        cache.mkdir(parents=True, exist_ok=True)
        clones = [fetch(manifest["repos"][key]["url"], cache / f"{key}.git") for key in ("hex", "transcribe_cpp")]
        sys.stdout.reconfigure(encoding="utf-8")
        sys.stdout.write(digest(manifest, state, *clones, args.patches))


if __name__ == "__main__":
    main()
