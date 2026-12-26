"""Record selected libtest names and reconcile them with each Cargo command's outcomes."""

from collections import Counter
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
from time import perf_counter
import tomllib


COMMANDS = {
    "linux": dict(stable="asr-runtime", dev="asr-runtime,dev", boundary="!",
                  boundary_asr="!asr-runtime", desktop="", stable_ui=""),
    "windows": dict(routing="asr-runtime,dev", stress_lib="asr-runtime,dev",
                    stress_bin="asr-runtime,dev", dev_lib="asr-runtime,dev", no_asr="dev",
                    dev_bin="asr-runtime,dev", boundary="!", desktop="",
                    sync="", integration="asr-runtime,dev"),
}
WINDOWS_SHARDS = {
    "library-asr": ("dev_lib",),
    "ui-asr": ("dev_bin", "stress_bin"),
    "admission-stress": ("routing", "stress_lib", "no_asr"),
    "baseline-pipeline": ("boundary", "desktop"),
    "integration": ("sync", "integration"),
}
SHARDS = {
    "windows": WINDOWS_SHARDS,
    "linux": {"stable-asr": ("stable",), "dev-asr": ("dev",),
              "baseline": ("boundary", "boundary_asr", "desktop", "stable_ui")},
}
NON_INVENTORY_PARTS = {
    "windows": frozenset({"checks", "ui-kit"}),
    "linux": frozenset(),
}
MINIMUM_REDUCED_PARTS = {
    "windows": frozenset({"checks", "ui-asr", "ui-kit"}),
    "linux": frozenset({"dev-asr", "baseline"}),
}
# Windows argument vectors from the unsharded #585 artifact, run 46429579882,
# plus the folded windows-integration commands (sync, integration).
# dev_bin also selects the annotation source-removal witness.
# SHA-256 of each ordered array as compact, ASCII-escaped JSON without a newline.
WINDOWS_ARGUMENT_FINGERPRINTS = {
    "boundary": "be12bb966c9890a23fa810975e01074a548a57b1ebc42f32df821171310be94e",
    "desktop": "380d4bd63f6739bef0f1a41a0234936b52ae9748d4e85e3c4516f919de1637af",
    "dev_bin": "248a7bcce330305717516635c1a984dca64772d46e545b730dfa3937e22cc029",
    "dev_lib": "cd2438009055d883da45b8c301defae555d4a35f3477d98ef74b3b487fd0ea00",
    "integration": "f52cee9606c57af1152f487a1a80199495295aaa23735423c2cc8ea734121eef",
    "no_asr": "4bd5a185e206eb0dea9324420902fc92e154110347bfe40e01b4c29815d6abcd",
    "routing": "2788e3ca9a8258c04dcc8770f7fbb20f3d96b0bcc0a3b55827b9a9b43eaa1774",
    "stress_bin": "07986abd9e5c10900a5393294dba173399bcecbe944f36107e549223c40de8f2",
    "stress_lib": "0638851ef0dd507882ced30a06cc6e26a72617fdabd2e34c8773f4bdc01a1507",
    "sync": "978ae43270356594d62089828f5c9a9f934a00ad664f7f4d874ef22e09a49096",
}
# Linux argument vectors from the unsharded artifact, plus the Stable UI subset.
LINUX_ARGUMENT_FINGERPRINTS = {
    "boundary": "be12bb966c9890a23fa810975e01074a548a57b1ebc42f32df821171310be94e",
    "boundary_asr": "dcf434bf00e58fadbd5ac8103595064422014b8790b90c6780c141f9c5968102",
    "desktop": "14dc89cd147fed91f7afef8060f697b123339062cae1437c2e97aa127c8e8294",
    "dev": "74307c5eb041190d368d0bbc9dc3afe9ed38dcfc2a4873e7d022078c838146ad",
    "stable": "a06d7a076b1458570d3fa32bc5bf3973dd04ba47eb1175698971a102d5bb8a2e",
    "stable_ui": "939ddb811784c6178a5305961022a7e8be891a2811ba0bb3abf9ff20219ebe4c",
}
ARGUMENT_FINGERPRINTS = {"windows": WINDOWS_ARGUMENT_FINGERPRINTS, "linux": LINUX_ARGUMENT_FINGERPRINTS}
DOCTESTS = {"stable": {"meetings_domain", "meetings_tools", "sidenote", "sidenote_recorder", "sidenote_screen", "sidenote_screen_worker", "sidenote_speakers", "sidenote_sync"}, "dev": {"sidenote"}}
ANNOTATION_SOURCE_WITNESSES = (
    "core::annotations::tests::hexannotation_removed_before_send_is_rejected",
    "core::annotations::tests::hexannotation_removed_before_save_is_rejected",
    "core::annotations::tests::hexannotation_changed_before_send_is_rejected",
    "core::annotations::tests::hexannotation_changed_before_save_is_rejected",
)
WINDOWS_TEST_EXCEPTIONS = Path(__file__).resolve().parent.parent / ".github/windows-test-exceptions.toml"
SUMMARY = re.compile(r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; "
                     r"(\d+) ignored; (\d+) measured; (\d+) filtered out", re.M)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def feature_flags(args):
    args = args[:args.index("--")] if "--" in args else args
    features = sorted(args[args.index("--features") + 1].split(",")) if "--features" in args else []
    return ("!" if "--no-default-features" in args else "") + ",".join(features)


def libtest_filters(args):
    options = args[args.index("--") + 1:] if "--" in args else []
    return "--exact" in options, [item for item in options if not item.startswith("-")]


def selects(item, name, exact):
    return item == name if exact else item in name


def dead_filters(args, active):
    """Return the libtest filters in args that select none of the active test names."""
    exact, filters = libtest_filters(args)
    return [item for item in filters if not any(selects(item, name, exact) for name in active)]


# Follow rustfmt module declarations from the two Cargo roots. Ignore unknown
# predicates and generated items: only the compiled inventory can settle those.
SOURCE_ITEM = re.compile(
    r'^(?P<indent> *)(?P<attrs>(?:#\[[^\]]+\]\s*)*)'
    r'(?:pub(?:\([^)]*\))?\s+)?(?:mod\s+(?P<mod>\w+)\s*(?P<body>[;{])'
    r'|fn\s+(?P<fn>\w+)\s*\(\s*\)|(?P<end>}))', re.M)
NON_CODE = re.compile(r'//[^\n]*|/\*.*?\*/|r(#+)".*?"\1|"(?:[^"\\]|\\.)*"', re.S)


def windows_cfg(attrs, windows):
    for attr in re.findall(r'#\[([^]]+)\]', attrs):
        attr = re.sub(r'\s+', '', attr)
        if not attr.startswith("cfg("):
            if attr.startswith(("ignore", "cfg_attr", "path")):
                return None
            continue
        expr = attr[4:-1]
        if expr.startswith("all("):
            expr = expr[4:-1]
        for term in expr.rstrip(",").split(","):
            if term in ("windows", 'target_os="windows"'):
                windows = True
            elif term not in ("test", 'feature="desktop"', 'feature="dev"',
                              'feature="asr-runtime"', 'feature="ui-kit"'):
                return None
    return windows


def windows_tests(path, folder, prefix="", windows=False):
    source = path.read_text(encoding="utf-8")
    if not windows and "windows" not in source and not re.search(r"\bmod\s+\w+;", source):
        return
    if re.search(r"/\*(?:(?!\*/).)*?/\*", source, re.S):
        return

    def mask(match):
        value = match[0]
        if value in ('"windows"', '"desktop"', '"dev"', '"asr-runtime"', '"ui-kit"'):
            return value
        return " " + "\n" * value.count("\n")

    source = NON_CODE.sub(mask, source)
    inner = re.findall(r"^#!\[cfg\([^]]+\)\]", source, re.M)
    windows = windows_cfg("".join(inner).replace("#!", "#"), windows)
    stack = [(0, folder, prefix, windows)]
    for item in SOURCE_ITEM.finditer(source):
        indent, folder, prefix, enabled = stack[-1]
        width = len(item["indent"])
        if item["end"] and width == indent - 4:
            stack.pop()
        elif width == indent and enabled is not None:
            attrs = item["attrs"]
            active = windows_cfg(attrs, enabled)
            if name := item["mod"]:
                child = folder / name
                if item["body"] == "{":
                    if not source.startswith("\n", item.end()):
                        continue
                    stack.append((indent + 4, child, prefix + name + "::", active))
                elif active is not None:
                    file = child.with_suffix(".rs")
                    if not file.is_file():
                        file = child / "mod.rs"
                    if file.is_file():
                        yield from windows_tests(file, child, prefix + name + "::", active)
            elif active and item["fn"] and "#[test]" in attrs:
                yield path, source.count("\n", 0, item.start("fn")) + 1, prefix + item["fn"]


def check_windows_source(root):
    workflow = (root / ".github/workflows/ci.yml").read_text(encoding="utf-8")
    job = re.search(r"^  windows:\s*\n(.*?)(?=^  \S|\Z)", workflow, re.M | re.S)
    if not job:
        return 0
    commands = []
    for line in job[1].replace("\\\n", " ").splitlines():
        if line.strip().startswith("inventory run "):
            args = shlex.split(line, comments=True)
            if "-p" in args and args[args.index("-p") + 1] == "sidenote":
                commands.append(args)
    failed = False
    for target, file in (("lib", "lib.rs"), ("bin", "main.rs")):
        runs = [libtest_filters(args) for args in commands if "--" + target in args]
        if not runs or not (root / "src" / file).is_file():
            continue
        for path, line, name in windows_tests(root / "src" / file, root / "src"):
            if any(not filters or any(selects(item, name, exact) for item in filters)
                   for exact, filters in runs):
                continue
            print(f"{path}:{line}: Windows-only test {name} has no CI filter. "
                  f"Add {name} to inventory run dev_{target} in .github/workflows/ci.yml "
                  "and update its WINDOWS_ARGUMENT_FINGERPRINTS entry.")
            failed = True
    return int(failed)


def listed(output):
    names = re.findall(r"^(.+): test$", output, re.M)
    counts = re.findall(r"^(\d+) tests?, 0 benchmarks?$", output, re.M)
    require(counts and sum(map(int, counts)) == len(names), "incomplete libtest listing")
    return names


def outcomes(output, native_log=None):
    if native_log is None:
        return re.findall(r"^test (.+) \.\.\. (ok|FAILED|ignored)(?:, .*)?$", output, re.M)
    return [(line.rsplit(maxsplit=1)[-1], line.split()[0].rstrip(":"))
            for line in native_log.splitlines()]


def verify_shard_arguments(report, job):
    command = report["command"]
    canonical = json.dumps(report["args"], ensure_ascii=True, separators=(",", ":")).encode("ascii")
    require(sha256(canonical).hexdigest() == ARGUMENT_FINGERPRINTS[job].get(command),
            f"{command}: arguments differ from the original {job.title()} command")


def verify(reports, commands):
    require(Counter(report["command"] for report in reports) == Counter(commands.keys()),
            "missing or duplicate command report")
    for report in reports:
        command = report["command"]
        require(feature_flags(report["args"]) == commands[command], f"{command}: wrong Cargo features")
        require(report["status"] == 0, f"{command}: Cargo failed")
        expected, suites = report["expected"], report["suites"]
        require(expected and Counter(map(tuple, expected)) == Counter(tuple(s["key"]) for s in suites),
                f"{command}: missing, duplicate or mismatched suite (including doctests)")
        if command == "dev_lib":
            active = [name for suite in suites for name in suite["selected"] if name not in suite["ignored"]]
            for module in ("meeting_delete", "settle"):
                require(any(name.startswith(f"core::{module}::recovery_tests::") for name in active),
                        f"dev_lib: {module} recovery tests missing or ignored")
        if command in {"stable", "dev", "dev_lib"}:
            active = {name for suite in suites for name in suite["selected"] if name not in suite["ignored"]}
            missing = [name for name in ANNOTATION_SOURCE_WITNESSES if name not in active]
            require(not missing,
                    f"{command}: annotation source witnesses missing or ignored: {', '.join(missing)}")
        if command == "stable_ui":
            exact = report["args"][report["args"].index("--exact") + 1:]
            selected = Counter(name for suite in suites for name in suite["selected"] if name not in suite["ignored"])
            require(exact and selected == Counter(exact), "stable_ui: Stable UI tests missing or ignored")
        dead = dead_filters(report["args"], {name for suite in suites for name in suite["selected"]
                                             if name not in suite["ignored"]})
        require(not dead, f"{command}: test filters that run no test: {', '.join(dead)}")
        for suite in suites:
            context = f"{command}/{suite['key'][:3]}"
            selected, ignored = Counter(suite["selected"]), Counter(suite["ignored"])
            require(not ignored - selected, f"{context}: ignored tests absent from selection")
            wanted = Counter({(name, "ok"): n for name, n in (selected - ignored).items()})
            wanted.update({(name, "ignored"): n for name, n in ignored.items()})
            require(suite["status"] == 0 and Counter(map(tuple, suite["outcomes"])) == wanted,
                    f"{context}: named outcomes differ from inventory")
            summaries = suite["summaries"]
            require(summaries and all(s[0] == "ok" and s[2] == s[4] == 0 for s in summaries)
                    and sum(s[1] for s in summaries) == sum((selected - ignored).values())
                    and sum(s[3] for s in summaries) == sum(ignored.values()),
                    f"{context}: missing or inconsistent libtest summary")


def normalize_expected_entries(job, selected, *, full_run=False, require_minimum=False):
    shards = SHARDS[job]
    non_inventory = NON_INVENTORY_PARTS[job]
    known_parts = set(shards) | non_inventory
    if selected is None:
        return dict(shards)
    require(isinstance(selected, list) and selected, f"invalid expected {job.title()} shards")
    if all(isinstance(item, str) for item in selected):
        require(all(item in shards for item in selected) and len(set(selected)) == len(selected),
                f"invalid expected {job.title()} shards")
        seen_parts = set(selected)
        expected = {item: shards[item] for item in selected}
    else:
        require(job == "windows" and all(isinstance(item, dict) for item in selected),
                f"invalid expected {job.title()} shards")
        expected = {}
        seen_names = set()
        seen_parts = set()
        for entry in selected:
            require(set(entry.keys()) == {"name", "parts"}, f"invalid expected {job.title()} entry")
            name, parts = entry["name"], entry["parts"]
            require(isinstance(name, str) and name and name not in seen_names,
                    f"invalid or duplicate {job.title()} entry name")
            require(isinstance(parts, list) and parts and all(isinstance(p, str) for p in parts),
                    f"{name}: invalid {job.title()} parts list")
            seen_names.add(name)
            commands = []
            for part in parts:
                require(part in known_parts, f"{name}: unexpected {job.title()} part {part}")
                require(part not in seen_parts, f"{name}: duplicate {job.title()} part {part}")
                seen_parts.add(part)
                if part in shards:
                    commands.extend(shards[part])
            if commands:
                expected[name] = tuple(commands)
    if full_run:
        missing = sorted(known_parts - seen_parts)
        require(not missing, f"missing required full-run {job.title()} part(s): {', '.join(missing)}")
    if require_minimum:
        missing = sorted(MINIMUM_REDUCED_PARTS[job] - seen_parts)
        require(not missing, f"missing required reduced-run {job.title()} part(s): {', '.join(missing)}")
    return expected


def verify_shards(shards, job, selected=None, *, full_run=False, require_minimum=False):
    expected = normalize_expected_entries(job, selected, full_run=full_run, require_minimum=require_minimum)
    commands = {name: COMMANDS[job][name] for names in expected.values() for name in names}
    require(shards.keys() == expected.keys(), f"missing or unexpected {job.title()} shard artifact")
    for shard, reports in shards.items():
        require(Counter(report["command"] for report in reports) == Counter(expected[shard]),
                f"{shard}: missing, duplicate or misplaced {job.title()} command")
    verify([report for reports in shards.values() for report in reports], commands)


def tests_run(reports):
    return {("/".join(suite["key"][:3]), name) for report in reports for suite in report["suites"]
            for name in suite["selected"] if name not in suite["ignored"]}


def verify_windows_coverage(windows, linux, exceptions, *, full_run=False):
    """Fail when a compiled Windows test runs in no job, or when an exception is not needed.

    A test that only Linux runs counts as run, and the returned number says how many there are.
    Linux never compiles a Windows-only test, so it can hide one only if both systems define the same name.
    A reduced run compiles fewer targets, so it checks only the exceptions of those it compiled.
    """
    compiled, targets = set(), set()
    for report in windows:
        for suite in report["suites"]:
            target = "/".join(suite["key"][:3])
            names = set(suite.get("compiled", ()))
            require(names >= set(suite["selected"]), f"{report['command']}/{target}: incomplete compiled test list")
            targets.add(target)
            compiled |= {(target, name) for name in names}
    allowed = set()
    for target, tests in exceptions.items():
        for name, reason in tests.items():
            require(isinstance(reason, str) and reason.strip(), f"{target} {name}: exception has no reason")
            allowed.add((target, name))
    on_windows, on_linux = tests_run(windows), tests_run(linux)
    unrun = compiled - on_windows - on_linux
    missing = sorted(unrun - allowed)
    require(not missing, "compiled Windows tests that no CI job runs:\n  "
            + "\n  ".join(map(" ".join, missing)))
    stale = sorted(item for item in allowed - unrun if full_run or item[0] in targets)
    require(not stale, "Windows test exceptions that are not needed:\n  " + "\n  ".join(map(" ".join, stale)))
    return len(compiled - on_windows - unrun)


def capture(command, env):
    return subprocess.run(command, env=env, stdout=subprocess.PIPE, encoding="utf-8", errors="replace")


def doc_command(rustdoc, args):
    # Cargo forwards the inventory runner to doctest executables. Rustdoc itself owns these suites.
    command = [rustdoc]
    arguments = iter(args)
    for arg in arguments:
        if arg in {"--test-runtool", "--test-runtool-arg"}:
            next(arguments)
        else:
            command.append(arg)
    return command


def harness(mode, args):
    started = perf_counter()
    env = os.environ.copy()
    scratch = env.pop("CI_TEST_INVENTORY", None)
    rustdoc = env.pop("CI_TEST_REAL_RUSTDOC", None)
    if rustdoc:
        env.pop("RUSTDOC", None)
    native = mode == "native"
    if not native:
        args = doc_command(rustdoc, args)
    if not scratch or not native and "--test" not in args:
        return subprocess.call(args, env=env)

    def flags(*values):
        return list(values) if native else [arg for value in values for arg in ("--test-args", value)]

    list_started = perf_counter()
    selected = capture([*args, *flags("--list")], env)
    ignored = capture([*args, *flags("--list", "--ignored")], env)
    # Command filters hide tests from the listings above. Windows CI compares this full one with what ran.
    compiled = capture([args[0], "--list"], env) if native and os.name == "nt" else None
    list_seconds = perf_counter() - list_started
    with tempfile.TemporaryDirectory(dir=scratch) as logs:
        log = Path(logs) / "libtest.log"
        execution_started = perf_counter()
        result = capture([*args, *flags("--logfile", str(log))] if native else args, env)
        execution_seconds = perf_counter() - execution_started
        print(result.stdout, end="", flush=True)
        require(selected.returncode == ignored.returncode == 0, "libtest listing failed")
        summaries = [
            [row[0], *map(int, row[1:])] for row in SUMMARY.findall(result.stdout)
        ]
        record = dict(selected=listed(selected.stdout), ignored=listed(ignored.stdout),
                      status=result.returncode, summaries=summaries[-1:] if native else summaries,
                      outcomes=outcomes(result.stdout, log.read_text(encoding="utf-8") if native else None))
    if compiled:
        require(compiled.returncode == 0, "full libtest listing failed")
        record["compiled"] = listed(compiled.stdout)
    if native:
        record["ref"] = os.path.normcase(str(Path(args[0]).resolve()))
    else:
        record["ref"] = args[args.index("--crate-name") + 1]
        record["doc_features"] = sorted(
            match[1] for arg in args if (match := re.fullmatch(r'(?:--cfg=)?feature="([^"]+)"', arg))
        )
    record["listing_seconds"] = list_seconds
    record["wrapper_seconds"] = perf_counter() - started - list_seconds - execution_seconds
    with tempfile.NamedTemporaryFile(mode="w", dir=scratch, suffix=".json", delete=False) as report:
        json.dump(record, report)
    return result.returncode


def cargo_suites(command, env):
    suites = {}
    with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, encoding="utf-8", errors="replace") as cargo:
        for line in cargo.stdout:
            try:
                event = json.loads(line)
            except ValueError:
                print(line, end="", flush=True)
                continue
            if not isinstance(event, dict) or event.get("reason") not in {
                "compiler-artifact", "compiler-message", "build-script-executed", "build-finished",
            }:
                print(line, end="", flush=True)
            if not isinstance(event, dict) or event.get("reason") != "compiler-artifact":
                continue
            if event["profile"]["test"] and event["executable"]:
                target = event["target"]
                manifest = Path(event["manifest_path"]).read_text(encoding="utf-8-sig")
                package = tomllib.loads(manifest)["package"]["name"]
                ref = os.path.normcase(str(Path(event["executable"]).resolve()))
                suites[ref] = [package, target["kind"][0], target["name"], *sorted(event["features"])]
        return cargo.wait(), suites


def run(command, args, directory):
    started = perf_counter()
    directory.mkdir(exist_ok=True)
    report = directory / f"{command}.json"
    require(not report.exists(), f"{command}: duplicate command execution")
    script = str(Path(__file__).resolve())
    runner = json.dumps([sys.executable, "-I", script, "native"], ensure_ascii=False)
    target = os.environ["CARGO_BUILD_TARGET"]
    with tempfile.TemporaryDirectory() as temp:
        env = dict(os.environ, CI_TEST_INVENTORY=temp)
        if command in DOCTESTS:
            rustdoc = env.get("RUSTDOC") or shutil.which("rustdoc")
            require(rustdoc, "rustdoc executable missing")
            shim = Path(temp) / "rustdoc"
            shim.write_text("#!/bin/sh\nexec " + shlex.join([sys.executable, "-I", script, "doc"]) + ' "$@"\n',
                            encoding="utf-8")
            shim.chmod(0o700)
            env.update(RUSTDOC=str(shim), CI_TEST_REAL_RUSTDOC=rustdoc)
        before_cargo = perf_counter()
        status, expected = cargo_suites(
            ["cargo", "test", "--message-format=json-render-diagnostics", "--config",
             f"target.{target}.runner={runner}", *args], env,
        )
        after_cargo = perf_counter()
        for crate in DOCTESTS.get(command, ()):
            libs = [key for key in expected.values() if key[1] == "lib" and key[2].replace("-", "_") == crate]
            require(len(libs) == 1, f"{command}: missing lib artifact for doctest {crate}")
            expected[crate] = [libs[0][0], "doctest", crate, *libs[0][3:]]
        suites = []
        for raw in sorted(Path(temp).glob("*.json")):
            suite = json.loads(raw.read_text(encoding="utf-8"))
            ref = suite.pop("ref")
            require(ref in expected, f"{command}: suite has no matching Cargo artifact")
            key = expected[ref]
            if "doc_features" in suite:
                key = [*key[:3], *suite.pop("doc_features")]
            suites.append(dict(suite, key=key))
    listing = sum(suite["listing_seconds"] for suite in suites)
    wrapper = before_cargo - started + perf_counter() - after_cargo
    wrapper += sum(suite["wrapper_seconds"] for suite in suites)
    report.write_text(json.dumps(dict(command=command, args=args, target=target, status=status,
                                      expected=list(expected.values()), suites=suites,
                                      listing_seconds=listing, wrapper_seconds=wrapper), indent=2), encoding="utf-8")
    print(f"{command}: listing {listing:.3f}s, wrapper bookkeeping {wrapper:.3f}s", flush=True)
    return status


def read_reports(directory, target, *, shard_job=None):
    reports = [json.loads(path.read_text(encoding="utf-8")) for path in sorted(directory.glob("*.json"))]
    require(all(report["target"] == target for report in reports), "wrong Cargo build target")
    if shard_job is not None:
        for report in reports:
            verify_shard_arguments(report, shard_job)
    return reports


def read_shards(artifacts, job, target):
    prefix = f"test-inventory-{job}-shard-"
    return {path.name.removeprefix(prefix): read_reports(path, target, shard_job=job)
            for path in artifacts.glob(f"{prefix}*") if path.is_dir()}


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    mode, *args = sys.argv[1:]
    if mode == "check-windows-source":
        return check_windows_source(Path("."))
    if mode in {"native", "doc"}:
        return harness(mode, args)
    temp = Path(os.environ["RUNNER_TEMP"])
    directory = temp / "test-inventory"
    if mode == "run":
        return run(args[0], args[1:], directory)
    target = os.environ["CARGO_BUILD_TARGET"]
    if mode in {"verify-linux", "verify-windows"}:
        job = mode.removeprefix("verify-")
        full_run = False
        require_minimum = False
        if args and args[0] in {"--full", "--reduced"}:
            flag = args.pop(0)
            full_run = flag == "--full"
            require_minimum = flag == "--reduced"
        require(len(args) <= 1, "expected at most one JSON shard list")
        selected = json.loads(args[0]) if args else None
        require(not args or isinstance(selected, list), "expected a JSON shard list")
        artifacts = temp / "shard-inventories"
        shards = read_shards(artifacts, job, target)
        verify_shards(shards, job, selected, full_run=full_run, require_minimum=require_minimum)
        print(f"Verified all {len(shards)} {job.title()} shard inventories")
        if job == "windows":
            linux = read_shards(artifacts, "linux", "x86_64-unknown-linux-gnu")
            exceptions = tomllib.loads(WINDOWS_TEST_EXCEPTIONS.read_text(encoding="utf-8"))
            only_linux = verify_windows_coverage(
                [report for reports in shards.values() for report in reports],
                [report for reports in linux.values() for report in reports], exceptions, full_run=full_run,
            )
            print(f"Every compiled Windows test runs in CI or is a named exception; {only_linux} run only on Linux")
        return 0
    require(mode == "verify", f"unknown inventory operation: {mode}")
    job = os.environ["GITHUB_JOB"]
    commands = COMMANDS[job]
    if job in SHARDS:
        raw_parts = os.environ.get("CI_TEST_PARTS")
        if raw_parts is not None:
            parts = [part.strip() for part in raw_parts.split(",") if part.strip()]
            known = set(SHARDS[job]) | NON_INVENTORY_PARTS[job]
            require(parts and len(set(parts)) == len(parts) and all(part in known for part in parts),
                    f"invalid {job.title()} parts list")
            selected_commands = [name for part in parts if part in SHARDS[job] for name in SHARDS[job][part]]
            require(selected_commands, f"no inventory commands for {job.title()} parts: {raw_parts}")
            commands = {name: commands[name] for name in selected_commands}
        else:
            commands = {name: commands[name] for name in SHARDS[job][os.environ["CI_TEST_SHARD"]]}
    reports = read_reports(directory, target, shard_job=job if job in SHARDS else None)
    verify(reports, commands)
    print(f"Verified {len(reports)} Cargo test command reports")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError) as error:
        sys.exit(f"CI test inventory: {error}")
