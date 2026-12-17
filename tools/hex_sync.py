"""Bring upstream Hex PRs into Sidenote's port crates.

  status            classify Hex PRs since the cursor: auto-apply, adapt-seam or skip
  apply PR|SHA      start a branch and land every hunk that has one exact home there
  mark PR|SHA ...   record a PR as ported or skipped in UPSTREAM_SYNC_STATE.toml
  advance           move the cursor past PRs that are recorded or skipped
  drift             rank ported files by how much Sidenote-only code is inside them

UPSTREAM_MANIFEST.toml says which Hex file each ported file came from. Only files
it maps can change; a hunk that fits nowhere, or in two places, is listed for you
to port by hand and is never guessed.
"""
import argparse
from dataclasses import dataclass, field
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import hex_upstream_watch as watch
from hex_upstream_watch import git, ignored

AUTO, ADAPT, SKIP = "auto-apply", "adapt-seam", "skip"
PR = re.compile(r"\(#(\d+)\)$|^Merge pull request #(\d+) ")
PIN = re.compile(r"^[+-]\s*(transcribe-cpp|rune[\w-]*)\s*=.*\brev\b", re.MULTILINE)
TESTS = re.compile(r"^#\[cfg\(test\)\]\n(?:#\[.*\]\n)*mod \w+ \{", re.MULTILINE)
STATE_HEADER = """\
# Which Hex PRs Sidenote has dealt with. Written by tools/hex_sync.py.
# Every Hex PR up to `cursor` was considered. [commits] records decisions, one line
# each in PR order so parallel ports rarely conflict. Ports made before this file
# existed are in the `ported` lists of UPSTREAM_MANIFEST.toml.
"""


def pr_number(subject):
    match = PR.search(subject)
    return int(match[1] or match[2]) if match else 0


def save_state(root, state):
    rows = sorted(state["commits"].items(), key=lambda row: (row[1]["pr"], row[0]))
    lines = [f'{sha} = {{ pr = {row["pr"]}, status = "{row["status"]}", '
             f'note = {json.dumps(row["note"], ensure_ascii=False)} }}' for sha, row in rows]
    text = "\n".join([STATE_HEADER, f'cursor = "{state["cursor"]}"', "", "[commits]", *lines]) + "\n"
    tomllib.loads(text)
    (root / watch.STATE).write_text(text, encoding="utf-8", newline="\n")


def parse_hunks(diff):
    """Return each hunk of a one-file diff as (header, [(tag, line), ...])."""
    hunks = []
    for line in diff.split("\n"):
        if line.startswith("@@"):
            hunks.append((line, []))
        elif hunks and line[:1] in ("+", "-", " "):
            hunks[-1][1].append((line[0], line[1:]))
    return hunks


def trim(body, context):
    """Keep at most `context` unchanged lines at each end of a hunk."""
    changed = [index for index, (tag, _) in enumerate(body) if tag != " "]
    return body[max(0, changed[0] - context):changed[-1] + 1 + context]


def find(lines, block):
    size = len(block)
    return [at for at in range(len(lines) - size + 1) if lines[at:at + size] == block]


def land(files, body):
    """Apply one hunk to the only place it fits. Return (local or None, outcome)."""
    for context in (3, 2, 1):
        part = trim(body, context)
        old = [text for tag, text in part if tag != "+"]
        new = [text for tag, text in part if tag != "-"]
        if sum(len(text.strip()) > 3 for text in old) < 2:
            break
        added = [text for text in new if text not in old and len(text.strip()) > 3]
        removed = [text for text in old if text not in new and len(text.strip()) > 3]
        spots = [(local, at) for local, lines in files.items() for at in find(lines, old)]
        if len(spots) == 1:
            local, at = spots[0]
            if sum(text in files[local] for text in added) * 2 > len(added):
                return None, "most of its new lines are already here; looks adapted before"
            files[local][at:at + len(old)] = new
            return local, "applied"
        if spots:
            return None, "fits in several places"
        done = [local for local, lines in files.items()
                if added and find(lines, new) and not any(text in lines for text in removed)]
        if done:
            return done[0], "already present"
    known = {text.strip() for lines in files.values() for text in lines}
    before = [text.strip() for tag, text in body if tag != "+" and len(text.strip()) > 3]
    share = sum(text in known for text in before)
    return None, f"{share} of {len(before)} old lines are here" if share else "none of its old lines are here"


@dataclass
class Plan:
    """What applying one Hex commit would do."""
    files: dict = field(default_factory=dict)    # local path -> new lines
    landed: list = field(default_factory=list)   # (Hex path, hunk header, local path, outcome)
    left: list = field(default_factory=list)     # (Hex path, hunk header, why a person must look)
    dropped: int = 0

    @property
    def kind(self):
        return ADAPT if self.left else AUTO if self.landed else SKIP


class Sync:
    def __init__(self, root, hex_dir):
        self.root, self.hex = root, hex_dir
        self.manifest = watch.load(root, watch.MANIFEST)
        self.state = watch.load(root, watch.STATE)
        self.repo = self.manifest["repos"]["hex"]
        self.head = git(hex_dir, "rev-parse", self.repo["branch"]).strip()
        self.locals = {}
        for entry in self.manifest["files"]:
            for item in entry["upstream"]:
                path, _, synced = item.partition("@")
                self.locals.setdefault(path, []).append((entry["local"], synced))
        self.earlier = {entry["local"]: entry.get("ported", []) for entry in self.manifest["files"]}

    def read(self, local):
        return (self.root / local).read_text(encoding="utf-8").split("\n")

    def write(self, local, lines):
        target = self.root / local
        newline = "\r\n" if b"\r\n" in target.read_bytes() else "\n"
        target.write_text("\n".join(lines), encoding="utf-8", newline=newline)

    def history(self, since):
        """Commits on Hex's branch after `since`, oldest first; a merged PR counts once."""
        log = git(self.hex, "log", "--reverse", "--first-parent", "--format=%H%x00%s", f"{since}..{self.head}")
        return [tuple(line.split("\0", 1)) for line in log.splitlines()]

    def resolve(self, name):
        name = name.removeprefix("#").rstrip("/").rpartition("/")[2]
        if name.isdigit() and len(name) < 7:
            found = [row for row in self.history(self.repo["base_sha"]) if pr_number(row[1]) == int(name)]
            if not found:
                raise SystemExit(f"PR #{name} is not on Hex's {self.repo['branch']} branch since the port base")
            return found[-1]
        if not re.fullmatch(r"[0-9a-f]{7,40}", name):
            raise SystemExit(f"{name!r} is not a PR number or commit SHA")
        try:
            return tuple(git(self.hex, "show", "-s", "--format=%H%x00%s", f"{name}^{{commit}}").strip().split("\0", 1))
        except subprocess.CalledProcessError:
            raise SystemExit(f"Hex has no commit {name}") from None

    def diff(self, sha, *paths):
        return git(self.hex, "diff", "--no-renames", "--no-ext-diff", "-U3", f"{sha}^1", sha, "--", *paths)

    def download(self, specs):
        """Fetch the files named by revision:path in one request; Git would fetch them one by one."""
        blobs = git(self.hex, "rev-parse", *specs)
        subprocess.run(["git", "-C", str(self.hex), "fetch", "--quiet", "--no-tags", "--no-write-fetch-head",
                        "--no-auto-gc", "--filter=blob:none", "--stdin", "origin"],
                       input=blobs.encode(), check=True)

    def targets(self, sha, path):
        """Ported files that came from `path` and do not contain `sha` yet."""
        for local, synced in self.locals[path]:
            if sha in self.earlier[local]:
                continue
            if not synced or subprocess.run(["git", "-C", str(self.hex), "merge-base", "--is-ancestor", sha, synced],
                                            stderr=subprocess.DEVNULL).returncode:
                yield local

    def plan(self, sha):
        plan, files = Plan(), {}
        self.diff(sha, "Cargo.toml", *self.locals)  # One request for every file the loop reads.
        names = git(self.hex, "diff", "--no-renames", "--name-status", f"{sha}^1", sha).splitlines()
        for status, path in (line.split("\t", 1) for line in names):
            watched = any(path == item or path.startswith(item + "/") for item in self.repo["watch"])
            if path == "Cargo.toml":
                pins = sorted(set(PIN.findall(self.diff(sha, path))))
                plan.left += [(path, "", f"Hex moved its {name} pin; check ours") for name in pins]
            elif ignored(path, self.repo["ignore"]) or not (watched or path in self.locals):
                plan.dropped += 1
            elif path not in self.locals:
                plan.left.append((path, "", "new Hex file" if status == "A" else
                                  "not ported here; a landed hunk may depend on it"))
            elif not (homes := list(self.targets(sha, path))):
                plan.dropped += 1
            elif status == "D":
                plan.left.append((path, "", "Hex removed or renamed this file; update the manifest"))
            else:
                for local in homes:
                    files.setdefault(local, self.read(local))
                for header, body in parse_hunks(self.diff(sha, path)):
                    local, outcome = land({name: files[name] for name in homes}, body)
                    if local:
                        plan.landed.append((path, header, local, outcome))
                    else:
                        plan.left.append((path, header, f"{outcome} ({', '.join(homes)})"))
        applied = {local for _, _, local, outcome in plan.landed if outcome == "applied"}
        plan.files = {local: files[local] for local in sorted(applied)}
        return plan

    def decision(self, sha):
        row = self.state["commits"].get(sha)
        return row["status"] if row else None

    def record(self, sha, subject, status, note):
        self.state["commits"][sha] = {"pr": pr_number(subject), "status": status, "note": note}
        save_state(self.root, self.state)

    def status(self, since=None):
        since = since or self.state["cursor"]
        groups = {AUTO: [], ADAPT: [], "recorded": [], SKIP: []}
        for sha, subject in self.history(since):
            done = self.decision(sha)
            if done:
                kind, note = "recorded", done
            else:
                plan = self.plan(sha)
                kind, note = plan.kind, f"{len(plan.landed)} hunks land, {len(plan.left)} left for you"
            groups[kind].append(f"  {sha[:9]} {subject} [{note}]")
        print(f"Hex {self.repo['branch']} {self.head[:9]}, since {since[:9]}")
        for kind, rows in groups.items():
            print(f"\n{kind}: {len(rows)}")
            if rows and kind != SKIP:
                print("\n".join(rows))

    def apply(self, name, dry_run=False):
        sha, subject = self.resolve(name)
        ref = pr_number(subject) or sha[:9]
        if self.decision(sha) and not dry_run:
            raise SystemExit(f"{ref} is already recorded as {self.decision(sha)}")
        if not dry_run and git(self.root, "status", "--porcelain").strip():
            raise SystemExit("the working tree has changes; commit them first or use a new worktree")
        plan = self.plan(sha)
        print(f"{plan.kind}: {subject}\n{self.repo['url']}/commit/{sha}")
        for path, header, local, outcome in plan.landed:
            print(f"  {outcome}: {path} {header.split('@@')[1].strip()} -> {local}")
        if plan.dropped:
            print(f"  ignored: {plan.dropped} files (macOS, site, Hex UI, or already synced)")
        if not dry_run and (plan.files or plan.kind == AUTO):
            git(self.root, "switch", "--quiet", "-c", f"port/hex-{ref}")
            for local, lines in plan.files.items():
                self.write(local, lines)
            if plan.kind == AUTO:
                self.record(sha, subject, "ported", subject)
            print(f"\nOn branch port/hex-{ref}; nothing is committed yet.")
        if plan.left:
            print("\nLeft for you. Put Sidenote behaviour in src/, not in the ported file:")
            for path, header, why in plan.left:
                print(f"  [ ] {path} {header}".rstrip() + f"\n      {why}")
            print(f'\nRead it: git -C "{self.hex.as_posix()}" show {sha[:9]} -- {plan.left[0][0]}')
            print(f"Then: python tools/hex_sync.py mark {ref} ported   (or: skipped --note WHY)")
        if plan.files:
            crates = sorted({local.split("/")[1] for local in plan.files})
            print("Check: cargo fmt --check, then cargo check --locked " + " ".join(f"-p {name}" for name in crates))
        return 2 if plan.left else 0

    def advance(self):
        for sha, _ in self.history(self.state["cursor"]):
            if not self.decision(sha) and self.plan(sha).kind != SKIP:
                break
            self.state["cursor"] = sha
        save_state(self.root, self.state)
        print(f"cursor: {self.state['cursor']}")

    def drift(self, top):
        """Compare each ported file with its Hex sources, at the mapped revision and today."""
        current = set(git(self.hex, "ls-tree", "-r", "--name-only", self.head).splitlines())
        sources = {}
        for entry in self.manifest["files"]:
            for path, _, base in (item.partition("@") for item in entry["upstream"]):
                specs = sources.setdefault(entry["local"], [])
                specs.append(f"{base or self.repo['base_sha']}:{path}")
                if path in current:
                    specs.append(f"{self.head}:{path}")
        self.download(sorted({spec for specs in sources.values() for spec in specs}))
        rows = []
        for entry in self.manifest["files"]:
            known = {line.strip() for line in git(self.hex, "show", *sources[entry["local"]]).splitlines()}
            text = (self.root / entry["local"]).read_text(encoding="utf-8")
            tests = TESTS.search(text)
            own, total, blocks = own_blocks(text[:tests.start()] if tests else text, known)
            rows.append((own, total, blocks, entry["local"]))
        rows.sort(key=lambda row: (-row[0], row[3]))
        print("Sidenote-only lines inside ported files, without tests and comments.\n"
              "To decouple a file, move its largest block into an unmapped file first.\n")
        print(f"{'own':>5} {'of':>5} {'blocks':>6}  file and largest block")
        for own, total, blocks, local in rows[:top]:
            _, start, end = max(blocks, default=(0, 0, 0))
            print(f"{own:5} {total:5} {len(blocks):6}  {local}:{start}-{end}")


def own_blocks(text, known):
    """Count code lines not in `known` and group them as (size, first line, last line)."""
    blocks, total, joined = [], 0, False
    for number, line in enumerate(map(str.strip, text.splitlines()), 1):
        if not line or line.startswith("//"):
            continue
        total += 1
        if line in known:
            joined = False
        elif joined:
            size, start, _ = blocks[-1]
            blocks[-1] = (size + 1, start, number)
        else:
            blocks.append((1, number, number))
            joined = True
    return sum(size for size, _, _ in blocks), total, blocks


def fetch(root, repo):
    """Keep one upstream clone in the shared Git folder, so every worktree reuses it."""
    common = Path(git(root, "rev-parse", "--path-format=absolute", "--git-common-dir").strip())
    folder = common / "upstream-cache" / "hex.git"
    folder.parent.mkdir(exist_ok=True)
    return watch.fetch(repo["url"], folder)


def self_test():
    import unittest
    import test_hex_sync
    suite = unittest.defaultTestLoader.loadTestsFromModule(test_hex_sync)
    return not unittest.TextTestRunner().run(suite).wasSuccessful()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--self-test", action="store_true", help="run the offline tests and exit")
    commands = parser.add_subparsers(dest="command")
    commands.add_parser("status").add_argument("--since", help="start from this Hex commit, not the cursor")
    command = commands.add_parser("apply")
    command.add_argument("commit", metavar="PR|SHA")
    command.add_argument("--dry-run", action="store_true", help="show the plan and change nothing")
    command = commands.add_parser("mark")
    command.add_argument("commit", metavar="PR|SHA")
    command.add_argument("status", choices=("ported", "skipped"))
    command.add_argument("--note", help="why; required for skipped")
    commands.add_parser("advance")
    commands.add_parser("drift").add_argument("--top", type=int, default=10)
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    if not args.command:
        parser.error("choose a command")
    if args.command == "mark" and args.status == "skipped" and not args.note:
        parser.error("a skipped PR needs --note")
    sys.stdout.reconfigure(encoding="utf-8")
    sync = Sync(ROOT, fetch(ROOT, watch.load(ROOT, watch.MANIFEST)["repos"]["hex"]))
    if args.command == "apply":
        return sync.apply(args.commit, args.dry_run)
    if args.command == "mark":
        sha, subject = sync.resolve(args.commit)
        sync.record(sha, subject, args.status, args.note or subject)
        print(f"{args.status}: {subject}")
    elif args.command == "status":
        sync.status(args.since)
    elif args.command == "drift":
        sync.drift(args.top)
    else:
        sync.advance()
    return 0


if __name__ == "__main__":
    sys.exit(main())
