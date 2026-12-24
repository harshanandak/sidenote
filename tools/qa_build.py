"""Pack CI's debug sidenote.exe for QA, and check a packed build before QA runs it.

The packed folder is not a release: it holds a debug build, any DLL a clean
Windows PC lacks, build.json and README.txt.
"""

import argparse
from contextlib import redirect_stdout
import importlib.util
import io
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys
import tempfile


TOOLS = Path(__file__).resolve().parent
EXE = "sidenote.exe"
TARGET = "x86_64-pc-windows-gnu"
SCENE = "settings-general"
SCENES_TIMEOUT = 60
# Windows ships these and the debug app imports them; the release list stays stricter.
QA_WINDOWS_DLLS = frozenset({"ktmw32.dll", "ncrypt.dll", "rpcrt4.dll"})
README = """This is NOT a release. It is a debug build that CI made to test one commit.
Run it only with headless arguments, for example:
  sidenote.exe --list-scenes
Without them it opens as the ordinary desktop app and uses your real SideNote data.
Do not measure speed with it. build.json names the commit and the CI run.
"""


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


imports = load("sidenote_package_imports", TOOLS / "check_package_imports.py")
routine = load("sidenote_qa_routine", TOOLS / "qa-routine" / "run.py")


def binaries(folder):
    return [(PurePosixPath(path.name), path.read_bytes()) for path in sorted(folder.iterdir())
            if path.suffix.casefold() in imports.PE_SUFFIXES]


def pack(exe, folder, dll_dir, sha, run_id):
    folder.mkdir(parents=True)
    shutil.copy2(exe, folder / EXE)
    available = {path.name.casefold(): path for path in dll_dir.iterdir() if path.suffix.casefold() == ".dll"}
    provided = imports.WINDOWS_DLLS | imports.DELAY_LOAD_ONLY_DLLS | QA_WINDOWS_DLLS
    packed = []
    queue = [folder / EXE]
    while queue:
        _, hard, delayed = imports.pe_imports(queue.pop().read_bytes())
        for name in sorted((hard | delayed) - provided):
            if name in available and name not in packed:
                shutil.copy2(available[name], folder / name)
                packed.append(name)
                queue.append(folder / name)
    errors = imports.check_binaries(binaries(folder), (), QA_WINDOWS_DLLS)
    if errors:
        raise ValueError("\n".join(errors))
    build = {
        "sha": sha,
        "run_id": run_id,
        "target": TARGET,
        "profile": "debug",
        "features": ["default", "dev"],
        "release": False,
    }
    (folder / "build.json").write_text(json.dumps(build, indent=2) + "\n", encoding="utf-8")
    (folder / "README.txt").write_text(README, encoding="utf-8")
    print(f"Packed {EXE} for {sha}, CI run {run_id}; extra DLLs: {', '.join(packed) or 'none'}")


def check_identity(folder, sha, run_id):
    build = json.loads((folder / "build.json").read_text(encoding="utf-8"))
    for key, expected in (("sha", sha), ("run_id", run_id), ("profile", "debug"), ("release", False)):
        if build.get(key) != expected:
            raise ValueError(f"build.json {key} is {build.get(key)!r}, expected {expected!r}")


def check_scenes(command, timeout=SCENES_TIMEOUT):
    """Run away from the checkout, with only Windows on PATH and every data folder temporary."""
    with tempfile.TemporaryDirectory(prefix="sidenote-qa-build-", ignore_cleanup_errors=True) as directory:
        variables = routine.build_env(Path(directory))
        if os.name == "nt":
            windows = os.environ["SystemRoot"]
            variables["PATH"] = os.pathsep.join((str(Path(windows, "System32")), windows))
            isolation = {"creationflags": subprocess.CREATE_NO_WINDOW}
        else:
            isolation = {"start_new_session": True}
        process = subprocess.Popen(command, cwd=directory, env=variables, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                   encoding="utf-8", errors="replace", **isolation)
        try:
            output, _ = process.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            raise ValueError(f"--list-scenes did not finish in {timeout}s") from None
        finally:
            routine.kill_process_tree(process)
    if process.returncode:
        raise ValueError(f"--list-scenes exited with code {process.returncode}: {output.strip()[:400]}")
    if SCENE not in output.split():
        raise ValueError(f"--list-scenes did not list {SCENE}: {output.strip()[:400]}")


def verify(folder, sha, run_id):
    check_identity(folder, sha, run_id)
    check_scenes([str((folder / EXE).resolve()), "--list-scenes"])
    print(f"Verified the QA build of {sha} from CI run {run_id}.")


def self_test():
    def rejects(expected, call, *args):
        try:
            call(*args)
        except ValueError as error:
            assert expected in str(error), error
        else:
            raise AssertionError(f"accepted a case that must fail with {expected!r}")

    with tempfile.TemporaryDirectory() as directory, redirect_stdout(io.StringIO()):
        root = Path(directory)
        dlls = root / "bin"
        dlls.mkdir()
        (dlls / "libOuter.dll").write_bytes(imports.fixture_pe("libinner.dll"))
        (dlls / "libinner.dll").write_bytes(imports.fixture_pe("kernel32.dll"))
        (dlls / "libunused.dll").write_bytes(imports.fixture_pe("kernel32.dll"))

        def packed(name, dll):
            exe = root / f"{name}.exe"
            exe.write_bytes(imports.fixture_pe(dll))
            pack(exe, root / name, dlls, "a" * 40, "7")
            return {path.name for path in (root / name).iterdir()}

        plain = {EXE, "build.json", "README.txt"}
        assert packed("static", "KERNEL32.dll") == plain
        assert packed("dynamic", "libouter.dll") == plain | {"libouter.dll", "libinner.dll"}
        rejects("missing imported DLL absent.dll", packed, "absent", "absent.dll")
        for dll in ("ktmw32.dll", "ncrypt.dll", "rpcrt4.dll"):
            (dlls / dll).write_bytes(imports.fixture_pe("kernel32.dll"))
            assert packed(dll, dll) == plain, dll
            errors = imports.check_binaries([(PurePosixPath(EXE), imports.fixture_pe(dll))], ())
            assert errors == [f"{EXE}: missing imported DLL {dll}"], errors

        check_identity(root / "static", "a" * 40, "7")
        rejects("build.json sha", check_identity, root / "static", "b" * 40, "7")
        rejects("build.json run_id", check_identity, root / "static", "a" * 40, "8")

    def python(code):
        return [sys.executable, "-I", "-c", code]

    check_scenes(python(f"print('home\\n{SCENE}')"))
    rejects("did not list", check_scenes, python("print('home')"))
    rejects("exited with code 2", check_scenes, python(f"print('{SCENE}'); raise SystemExit(2)"))
    rejects("did not finish", check_scenes, python("import time; time.sleep(60)"), 2)
    print("QA build self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    commands = parser.add_subparsers(dest="command")
    for name in ("pack", "verify"):
        command = commands.add_parser(name)
        command.add_argument("--folder", type=Path, required=True)
        command.add_argument("--sha", required=True)
        command.add_argument("--run-id", required=True)
        if name == "pack":
            command.add_argument("--exe", type=Path, required=True)
            command.add_argument("--dll-dir", type=Path, required=True)
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return 0
    if not args.command:
        parser.error("choose pack, verify or --self-test")
    try:
        if args.command == "pack":
            pack(args.exe, args.folder, args.dll_dir, args.sha, args.run_id)
        verify(args.folder, args.sha, args.run_id)
    except (OSError, ValueError) as error:
        print(f"QA build check failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
