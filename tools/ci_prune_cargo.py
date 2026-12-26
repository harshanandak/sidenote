"""Trim a successful CI writer's Cargo cache before upload."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
HASH = re.compile(r"-[0-9a-f]{16}$")


def names():
    packages, targets = set(), set()
    manifests = subprocess.check_output(["git", "ls-files", "*Cargo.toml"], cwd=ROOT, text=True)
    for name in manifests.splitlines():
        manifest = ROOT / name
        if "vendor" in Path(name).parts or "workspace" not in tomllib.loads(manifest.read_text(encoding="utf-8-sig")):
            continue
        data = json.loads(subprocess.check_output([
            "cargo", "metadata", "--offline", "--no-deps", "--format-version", "1",
            "--manifest-path", str(manifest),
        ], cwd=ROOT))
        for package in data["packages"]:
            packages.add(package["name"])
            for target in package["targets"]:
                if "custom-build" not in target["kind"]:
                    targets.add(target["name"])
                    targets.add(target["name"].replace("-", "_"))
    if not packages:
        raise ValueError("No workspace packages found")
    return packages, targets


def inside(root, path):
    if root.resolve() != root or path.resolve() != path or not path.is_relative_to(root) or path == root:
        raise ValueError(f"Unsafe cache path {path}")
    return path


def retry_readonly(function, filename, error):
    path = Path(filename)
    if os.name != "nt" or not isinstance(error[1], PermissionError) or path.resolve() != path:
        raise error[1]
    path.chmod(0o600)
    function(filename)


def trim(root, folder, matches, *, files_only=False):
    inside(root, folder)
    if not folder.exists():
        return
    before = after = 0
    for path in folder.iterdir():
        inside(root, path)
        directory = path.is_dir()
        if directory and files_only:
            continue
        size = (sum(os.lstat(os.path.join(parent, f)).st_size
                    for parent, _, files in os.walk(path) for f in files)
                if directory else path.stat().st_size)
        before += size
        if matches(path):
            if directory:
                shutil.rmtree(path, onerror=retry_readonly)
            else:
                path.unlink()
        else:
            after += size
    print(f"{folder.relative_to(root)}: {before:,} -> {after:,} bytes")


def prune(target, cargo, triple, profile, packages, targets):
    def artifact(path):
        stem = HASH.sub("", path.name.partition(".")[0])
        return path.is_file() and (stem in targets or stem.startswith("lib") and stem[3:] in targets)

    for base in (target / profile, target / triple / profile):
        inside(target, base)
        for group in ("deps", "examples"):
            trim(target, base / group, artifact)
        for group in (".fingerprint", "build"):
            trim(target, base / group, lambda p: HASH.sub("", p.name) in packages)
        trim(target, base / "incremental", lambda p: True)
        trim(target, base, artifact, files_only=True)
    # A fresh git checkout has new file times, which reruns Rune's build scripts and rebuilds it.
    trim(cargo, cargo / "registry/src", lambda p: True)


def self_test():
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp).resolve()
        target, cargo = root / "target", root / ".cargo"
        base = target / "linux/debug"
        suffix = "-0123456789abcdef"
        remove = [
            base / "my-app.exe", base / f"deps/my_app{suffix}.exe",
            base / f"deps/libmy_app{suffix}.rlib", base / f"deps/test_case{suffix}",
            base / f".fingerprint/my-app{suffix}/test", base / "incremental/my_app/state",
            target / f"debug/build/my-app{suffix}/output", cargo / "registry/src/pkg/file",
        ]
        keep = [
            base / f"deps/libmy_app_extra{suffix}.rlib", base / f"deps/libother{suffix}.rmeta",
            base / f".fingerprint/my-app-extra{suffix}/lib", cargo / "registry/cache/pkg.crate",
            cargo / "git/db/repo/file", cargo / "git/checkouts/repo/file", root / "outside",
        ]
        for path in remove + keep:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"x")
        prune(target, cargo, "linux", "debug", {"my-app"}, {"my-app", "my_app", "test_case"})
        assert all(p.exists() for p in keep) and not any(p.exists() for p in remove)
        unsafe = [root, target / "../outside", cargo, target]
        if os.name != "nt":
            unsafe.append(target / "escape")
            unsafe[-1].symlink_to(root, target_is_directory=True)
        for path in unsafe:
            try:
                trim(target, path, lambda p: True)
            except ValueError:
                continue
            raise AssertionError(path)
    print("Cargo prune self-test passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        triple = os.environ["CARGO_BUILD_TARGET"]
        msvc = triple.endswith("-msvc")
        workspace = ROOT / "crates/sidenote-asr" if msvc else ROOT
        prune(workspace / "target", Path.home() / ".cargo", triple,
              "release" if msvc else "debug", *names())
