"""Focused fixtures for the CI Cargo inventory contract."""

from hashlib import sha256
from io import StringIO
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import Mock, patch


MODULE = runpy.run_path(str(Path(__file__).with_name("ci_test_inventory.py")))
verify = MODULE["verify"]
outcomes = MODULE["outcomes"]
listed = MODULE["listed"]
verify_shards = MODULE["verify_shards"]
verify_shard_arguments = MODULE["verify_shard_arguments"]
RECOVERY_CASES = [
    "core::meeting_delete::recovery_tests::recovery_withholds_a_busy_lock",
    "core::settle::recovery_tests::recovery_rejects_linked_records",
]
STABLE_UI_CASES = [
    "ui::hex::settings::tests::privacy_connected_apps_disclosure_fits_and_opens_the_page_on_dev",
    "ui::hex::settings::tests::stable_hides_sync_and_external_app_setup",
]
ANNOTATION_SOURCE_WITNESSES = MODULE["ANNOTATION_SOURCE_WITNESSES"]


def suite(key, selected, ignored=()):
    return {
        "key": key, "selected": list(selected), "ignored": list(ignored), "status": 0,
        "outcomes": [(name, "ignored" if name in ignored else "ok") for name in selected],
        "summaries": [["ok", len(selected) - len(ignored), 0, len(ignored), 0, 0]],
    }


def shard_reports(job):
    shards = {}
    for role, names in MODULE["SHARDS"][job].items():
        reports = []
        for name in names:
            features = MODULE["COMMANDS"][job][name]
            args = ["--no-default-features"] if features.startswith("!") else []
            if features.lstrip("!"):
                args.extend(["--features", features.lstrip("!")])
            key = ["app", "lib", name]
            selected = ["unit::shared"]
            if name in {"stable", "dev", "dev_lib"}:
                selected.extend(ANNOTATION_SOURCE_WITNESSES)
            if name == "dev_lib":
                selected.extend(RECOVERY_CASES)
            if name == "stable_ui":
                args = ["--locked", "-p", "sidenote", "--bin", "sidenote", "--", "--exact", *STABLE_UI_CASES]
                selected = STABLE_UI_CASES
            reports.append(dict(command=name, args=args, status=0, expected=[key],
                                suites=[suite(key, selected)]))
        shards[role] = reports
    return shards


TARGETS = {"linux": "x86_64-unknown-linux-gnu", "windows": "x86_64-pc-windows-gnu"}


def baseline(job):
    role = "baseline" if job == "linux" else "baseline-pipeline"
    reports = shard_reports(job)[role]
    for report in reports:
        name = report["command"]
        if name in {"boundary", "boundary_asr"}:
            args = ["--locked", "-p", "sidenote", "--no-default-features"]
            if name == "boundary_asr":
                args.extend(["--features", "asr-runtime"])
            report["args"] = [*args, "--test", "channel_boundary"]
        elif name == "desktop":
            filters = ["core::agent_tools::", "core::ask_options::",
                       "core::meeting_watch::" if job == "linux" else "listener::pipeline_tests::",
                       "ui::ask_switch_tests::a_fallback_answer_through_the_real_ask_names_the_helper_that_answered_and_survives_reload"]
            report["args"] = ["--locked", "-p", "sidenote", "--lib", "--bin", "sidenote", "--", *filters]
            report["suites"] = [suite(report["expected"][0], [f + "case" if f.endswith("::") else f for f in filters])]
    return role, reports


def write_reports(directory, job, reports):
    directory.mkdir(parents=True, exist_ok=True)
    for report in reports:
        path = directory / (report["command"] + ".json")
        path.write_text(json.dumps(dict(report, target=TARGETS[job])), encoding="utf-8")


def change_argument(directory, command):
    path = directory / (command + ".json")
    report = json.loads(path.read_text(encoding="utf-8"))
    report["args"].insert(0, "--verbose")
    path.write_text(json.dumps(report), encoding="utf-8")


class WindowsSource(unittest.TestCase):
    def test_filters_and_platform_boundaries(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".github/workflows").mkdir(parents=True)
            (root / ".github/workflows/ci.yml").write_text(
                "  linux:\n    inventory run dev --lib -p sidenote -- missing\n"
                "  windows:\n    inventory run dev_lib -p sidenote --lib -- \\\n"
                "      group::covered_\n"
                "    inventory run desktop -p sidenote --lib -- --exact group::exact\n"
                "    inventory run dev_bin -p sidenote --bin sidenote -- missing\n"
                "  gate:\n    inventory run other -p sidenote --lib -- missing\n")
            src = root / "src"
            src.mkdir()
            (src / "lib.rs").write_text("""#[cfg(windows)]
#[test]
fn missing() {}
#[cfg(all(test, windows, feature = "asr-runtime"))]
mod group {
    #[test]
    fn covered_by_prefix() {}
    #[test]
    fn exact() {}
    #[test]
    fn exact_suffix() {}
}
#[cfg(not(windows))]
#[test]
fn other_os() {}
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn shared() {}
#[test]
fn portable() {}
#[cfg(windows)]
mod platform;
""")
            (src / "platform.rs").write_text("#[test]\nfn nested() {}\n")
            with patch("sys.stdout", new_callable=StringIO) as output:
                self.assertEqual(MODULE["check_windows_source"](root), 1)
            lines = output.getvalue().splitlines()
            self.assertEqual(len(lines), 3)
            self.assertIn("lib.rs:3: Windows-only test missing ", lines[0])
            self.assertIn("Add group::exact_suffix to inventory run dev_lib", lines[1])
            self.assertIn("platform.rs:2: Windows-only test platform::nested ", lines[2])


class InventoryWiring(unittest.TestCase):
    def test_read_reports_arguments(self):
        for job, target in TARGETS.items():
            with self.subTest(job=job), tempfile.TemporaryDirectory() as tmp:
                directory = Path(tmp)
                role, reports = baseline(job)
                write_reports(directory, job, reports)
                loaded = MODULE["read_reports"](directory, target, shard_job=job)
                verify_shards({role: loaded}, job, [role])
                change_argument(directory, "desktop")
                with self.assertRaisesRegex(ValueError, f"desktop: arguments differ from the original {job.title()}"):
                    MODULE["read_reports"](directory, target, shard_job=job)

    def test_read_shards_arguments(self):
        for job, target in TARGETS.items():
            with self.subTest(job=job), tempfile.TemporaryDirectory() as tmp:
                role, reports = baseline(job)
                directory = Path(tmp) / f"test-inventory-{job}-shard-{role}"
                write_reports(directory, job, reports)
                verify_shards(MODULE["read_shards"](Path(tmp), job, target), job, [role])
                change_argument(directory, "desktop")
                with self.assertRaisesRegex(ValueError, f"desktop: arguments differ from the original {job.title()}"):
                    MODULE["read_shards"](Path(tmp), job, target)

    def test_verify_arguments(self):
        for job, target in TARGETS.items():
            with self.subTest(job=job), tempfile.TemporaryDirectory() as tmp:
                role, reports = baseline(job)
                directory = Path(tmp) / "test-inventory"
                write_reports(directory, job, reports)
                env = dict(os.environ, RUNNER_TEMP=tmp, GITHUB_JOB=job, CARGO_BUILD_TARGET=target, CI_TEST_SHARD=role)
                env.pop("CI_TEST_PARTS", None)
                if job == "windows":
                    env["CI_TEST_PARTS"] = role
                command = [sys.executable, "-I", MODULE["__file__"], "verify"]
                result = subprocess.run(command, env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"Verified {len(reports)} Cargo test command reports", result.stdout)
                change_argument(directory, "desktop")
                result = subprocess.run(command, env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stderr.strip(),
                                 f"CI test inventory: desktop: arguments differ from the original {job.title()} command")

    def test_verify_shard_arguments(self):
        for job, target in TARGETS.items():
            for flag in ("--full", "--reduced"):
                with self.subTest(job=job, flag=flag), tempfile.TemporaryDirectory() as tmp:
                    shards = shard_reports(job)
                    if flag == "--reduced":
                        shards = {k: v for k, v in shards.items() if k in MODULE["MINIMUM_REDUCED_PARTS"][job]}
                    baseline_role, reports = baseline(job)
                    shards[baseline_role] = reports
                    selected = list(shards)
                    if job == "windows":
                        selected = [{"name": part, "parts": [part]} for part in [*shards, "checks", "ui-kit"]]
                    argv = [MODULE["__file__"], f"verify-{job}", flag, json.dumps(selected)]
                    env = dict(RUNNER_TEMP=tmp, CARGO_BUILD_TARGET=target)
                    artifacts = Path(tmp) / "shard-inventories"
                    directory = artifacts / f"test-inventory-{job}-shard-{baseline_role}"
                    write_reports(directory, job, reports)
                    change_argument(directory, "desktop")
                    result = subprocess.run([sys.executable, "-I", *argv], env=dict(os.environ, **env),
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode, 1)
                    self.assertEqual(result.stderr.strip(), "CI test inventory: "
                                     f"desktop: arguments differ from the original {job.title()} command")

                    fingerprints = {}
                    for role, reports in shards.items():
                        folder = artifacts / f"test-inventory-{job}-shard-{role}"
                        for report in reports:
                            if role != baseline_role:
                                args = json.dumps(report["args"], separators=(",", ":")).encode()
                                fingerprints[report["command"]] = sha256(args).hexdigest()
                            for row in report["suites"]:
                                row["compiled"] = row["selected"]
                        write_reports(folder, job, reports)
                    output = StringIO()
                    output.reconfigure = Mock()
                    exceptions = Path(tmp) / "exceptions.toml"
                    exceptions.touch()
                    with patch.dict(MODULE["ARGUMENT_FINGERPRINTS"][job], fingerprints), \
                            patch.dict(MODULE["main"].__globals__, WINDOWS_TEST_EXCEPTIONS=exceptions), \
                            patch.dict(os.environ, env), patch.object(sys, "argv", argv), \
                            patch.object(sys, "stdout", output):
                        self.assertEqual(MODULE["main"](), 0)
                        self.assertIn(f"Verified all {len(shards)} {job.title()} shard inventories",
                                      output.getvalue())
                        change_argument(directory, "desktop")
                        with self.assertRaisesRegex(ValueError, f"desktop: arguments differ from the original {job.title()}"):
                            MODULE["main"]()


class InventoryContract(unittest.TestCase):
    def setUp(self):
        self.commands = {"stable": "asr-runtime", "desktop": ""}
        lib = ["app", "lib", "app", "asr-runtime"]
        doc = ["app", "doctest", "app", "asr-runtime"]
        bin_key = ["app", "bin", "app"]
        self.reports = [
            dict(command="stable", args=["--features", "asr-runtime"], status=0, expected=[lib, doc],
                 suites=[suite(lib, ["unit::shared", "unit::ignored", *ANNOTATION_SOURCE_WITNESSES], ["unit::ignored"]),
                         suite(doc, ["src/lib.rs - example (line 3)"])]),
            dict(command="desktop", args=[], status=0, expected=[bin_key],
                 suites=[suite(bin_key, ["unit::shared"])]),
        ]

    def test_exact_per_command_multiset(self):
        verify(self.reports, self.commands)

    def test_missing_report(self):
        with self.assertRaisesRegex(ValueError, "command report"):
            verify(self.reports[:-1], self.commands)

    def test_missing_outcome(self):
        self.reports[0]["suites"][0]["outcomes"].pop()
        with self.assertRaisesRegex(ValueError, "named outcomes"):
            verify(self.reports, self.commands)

    def test_duplicate_command(self):
        with self.assertRaisesRegex(ValueError, "command report"):
            verify([*self.reports, self.reports[0]], self.commands)

    def test_duplicate_outcome(self):
        rows = self.reports[0]["suites"][0]["outcomes"]
        rows.append(rows[0])
        with self.assertRaisesRegex(ValueError, "named outcomes"):
            verify(self.reports, self.commands)

    def test_wrong_features(self):
        args = self.reports[0]["args"]
        self.reports[0]["args"] = ["--features", "dev", "--", "asr-runtime"]
        with self.assertRaisesRegex(ValueError, "Cargo features"):
            verify(self.reports, self.commands)
        self.reports[0]["args"] = args
        self.reports[0]["suites"][0]["key"] = ["app", "lib", "app", "dev"]
        with self.assertRaisesRegex(ValueError, "mismatched suite"):
            verify(self.reports, self.commands)

    def test_equal_count_wrong_name(self):
        self.reports[0]["suites"][0]["outcomes"][0] = ("unit::different", "ok")
        with self.assertRaisesRegex(ValueError, "named outcomes"):
            verify(self.reports, self.commands)

    def test_ignored_and_zero_count(self):
        self.assertEqual(listed("0 tests, 0 benchmarks\n"), [])
        zero = self.reports[1]["expected"][0]
        self.reports[1]["suites"] = [suite(zero, [])]
        verify(self.reports, self.commands)
        self.reports[0]["suites"][0]["outcomes"][1] = ("unit::ignored", "ok")
        with self.assertRaisesRegex(ValueError, "named outcomes"):
            verify(self.reports, self.commands)

    def test_missing_doctest(self):
        self.reports[0]["suites"].pop()
        with self.assertRaisesRegex(ValueError, "mismatched suite"):
            verify(self.reports, self.commands)

    def test_failed_command(self):
        self.reports[1]["status"] = 101
        with self.assertRaisesRegex(ValueError, "Cargo failed"):
            verify(self.reports, self.commands)

    def test_empty_report(self):
        self.reports[1].update(expected=[], suites=[])
        with self.assertRaisesRegex(ValueError, "mismatched suite"):
            verify(self.reports, self.commands)

    def test_nested_libtest_output(self):
        nested = "test unit::child ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored\n"
        self.assertEqual(outcomes(nested, "ok unit::shared\nignored: setup unavailable unit::ignored\n"),
                         [("unit::shared", "ok"), ("unit::ignored", "ignored")])
        self.assertEqual(outcomes("test src/lib.rs - example (line 3) ... ok\n"),
                         [("src/lib.rs - example (line 3)", "ok")])

    def test_stable_doctests_cover_every_workspace_lib(self):
        # The stable-asr shard runs `cargo test --workspace`, so Cargo emits a
        # doctest suite for every lib target among the workspace
        # default-members. run() must expect each one by crate name, or the
        # doctest harness record for a missing crate (sidenote_recorder)
        # fails with "suite has no matching Cargo artifact" after all tests
        # pass.
        root = Path(__file__).resolve().parent.parent
        workspace = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]
        expected = set()
        for member in workspace["default-members"]:
            directory = root / member
            if (directory / "src/lib.rs").is_file():
                package = tomllib.loads((directory / "Cargo.toml").read_text(encoding="utf-8"))
                expected.add(package["package"]["name"].replace("-", "_"))
        self.assertEqual(MODULE["DOCTESTS"]["stable"], expected)

    def test_windows_shards_complete(self):
        verify_shards(shard_reports("windows"), "windows")

    def test_windows_combined_entries_complete(self):
        full = shard_reports("windows")
        entries = [
            {"name": "checks-ui", "parts": ["checks", "ui-asr", "ui-kit"]},
            {"name": "core-integration", "parts": ["library-asr", "admission-stress", "baseline-pipeline", "integration"]},
        ]
        combined = {
            "checks-ui": full["ui-asr"],
            "core-integration": [*full["library-asr"], *full["admission-stress"], *full["baseline-pipeline"], *full["integration"]],
        }
        verify_shards(combined, "windows", entries)

    def test_windows_combined_entries_ui_only_and_tools_only(self):
        full = shard_reports("windows")
        ui_entries = [{"name": "checks-ui", "parts": ["checks", "ui-asr", "ui-kit"]}]
        verify_shards({"checks-ui": full["ui-asr"]}, "windows", ui_entries)
        tools_entries = [{"name": "ui-kit", "parts": ["ui-kit"]}]
        verify_shards({}, "windows", tools_entries)

    def test_windows_combined_entries_reject_missing_duplicate_unexpected(self):
        full = shard_reports("windows")
        valid_entries = [
            {"name": "checks-ui", "parts": ["checks", "ui-asr", "ui-kit"]},
            {"name": "core-integration", "parts": ["library-asr", "admission-stress", "baseline-pipeline", "integration"]},
        ]
        valid_artifacts = {
            "checks-ui": full["ui-asr"],
            "core-integration": [*full["library-asr"], *full["admission-stress"], *full["baseline-pipeline"], *full["integration"]],
        }
        # Missing command from one part inside a combined entry
        missing_cmd = dict(valid_artifacts)
        missing_cmd["core-integration"] = [r for r in valid_artifacts["core-integration"] if r["command"] != "sync"]
        with self.assertRaisesRegex(ValueError, "missing, duplicate or misplaced"):
            verify_shards(missing_cmd, "windows", valid_entries)
        # Missing artifact for a combined entry
        with self.assertRaisesRegex(ValueError, "Windows shard artifact"):
            verify_shards({"checks-ui": full["ui-asr"]}, "windows", valid_entries)
        # Unexpected artifact
        extra = dict(valid_artifacts)
        extra["extra"] = []
        with self.assertRaisesRegex(ValueError, "Windows shard artifact"):
            verify_shards(extra, "windows", valid_entries)
        # Duplicate part across entries
        dup_part = [
            {"name": "a", "parts": ["checks", "ui-asr"]},
            {"name": "b", "parts": ["ui-asr", "ui-kit"]},
        ]
        with self.assertRaisesRegex(ValueError, "duplicate Windows part"):
            verify_shards({}, "windows", dup_part)
        # Duplicate part within one entry
        dup_same = [{"name": "a", "parts": ["ui-asr", "ui-asr"]}]
        with self.assertRaisesRegex(ValueError, "duplicate Windows part"):
            verify_shards({}, "windows", dup_same)
        # Unexpected part name
        unknown_part = [{"name": "a", "parts": ["checks", "bogus"]}]
        with self.assertRaisesRegex(ValueError, "unexpected Windows part"):
            verify_shards({}, "windows", unknown_part)
        # Duplicate entry name
        dup_name = [
            {"name": "a", "parts": ["checks"]},
            {"name": "a", "parts": ["ui-kit"]},
        ]
        with self.assertRaisesRegex(ValueError, "duplicate Windows entry name"):
            verify_shards({}, "windows", dup_name)

    def test_full_and_reduced_runs_reject_dropped_parts(self):
        full_win = shard_reports("windows")
        core_entries = [
            {"name": "checks-ui", "parts": ["checks", "ui-asr", "ui-kit"]},
            {"name": "core-integration", "parts": ["library-asr", "admission-stress", "baseline-pipeline", "integration"]},
        ]
        core_artifacts = {
            "checks-ui": full_win["ui-asr"],
            "core-integration": [
                *full_win["library-asr"], *full_win["admission-stress"],
                *full_win["baseline-pipeline"], *full_win["integration"],
            ],
        }
        verify_shards(core_artifacts, "windows", core_entries, full_run=True)
        full_7_entries = [{"name": part, "parts": [part]} for part in (
            "library-asr", "ui-asr", "admission-stress", "baseline-pipeline",
            "checks", "integration", "ui-kit",
        )]
        verify_shards(full_win, "windows", full_7_entries, full_run=True)
        for drop in ("library-asr", "ui-asr", "admission-stress", "baseline-pipeline",
                     "checks", "integration", "ui-kit"):
            with self.subTest(job="windows-full", drop=drop):
                reduced_entries = [
                    {"name": e["name"], "parts": [p for p in e["parts"] if p != drop]}
                    for e in core_entries
                ]
                with self.assertRaisesRegex(ValueError, f"missing required full-run Windows part.*{drop}"):
                    verify_shards(core_artifacts, "windows", reduced_entries, full_run=True)

        full_linux = shard_reports("linux")
        all_linux = ["stable-asr", "dev-asr", "baseline"]
        verify_shards(full_linux, "linux", all_linux, full_run=True)
        for drop in all_linux:
            with self.subTest(job="linux-full", drop=drop):
                subset = [s for s in all_linux if s != drop]
                with self.assertRaisesRegex(ValueError, f"missing required full-run Linux part.*{drop}"):
                    verify_shards({s: full_linux[s] for s in subset}, "linux", subset, full_run=True)

        ui_entries = [{"name": "checks-ui", "parts": ["checks", "ui-asr", "ui-kit"]}]
        verify_shards({"checks-ui": full_win["ui-asr"]}, "windows", ui_entries, require_minimum=True)
        for drop in ("checks", "ui-asr", "ui-kit"):
            with self.subTest(job="windows-reduced", drop=drop):
                reduced_entries = [{"name": "checks-ui", "parts": [p for p in ui_entries[0]["parts"] if p != drop]}]
                with self.assertRaisesRegex(ValueError, f"missing required reduced-run Windows part.*{drop}"):
                    verify_shards({"checks-ui": full_win["ui-asr"]}, "windows", reduced_entries, require_minimum=True)

        ui_linux = ["dev-asr", "baseline"]
        verify_shards({s: full_linux[s] for s in ui_linux}, "linux", ui_linux, require_minimum=True)
        for drop in ui_linux:
            with self.subTest(job="linux-reduced", drop=drop):
                subset = [s for s in ui_linux if s != drop]
                with self.assertRaisesRegex(ValueError, f"missing required reduced-run Linux part.*{drop}"):
                    verify_shards({s: full_linux[s] for s in subset}, "linux", subset, require_minimum=True)

    def test_windows_integration_fingerprints(self):
        for name, args in (
            ("sync", ["--locked", "-p", "sidenote-sync", "--lib", "--", "worker::tests::"]),
            ("integration", ["--locked", "--features", "dev,asr-runtime", "-p", "sidenote",
                             "--test", "idle_cpu", "--test", "relay_preview", "--test", "meeting_delete_storage",
                             "--test", "meeting_delete_visibility", "--test", "fs_notify_contract"]),
        ):
            with self.subTest(command=name):
                key = ["sidenote", "lib", name]
                report = dict(command=name, args=args, status=0, expected=[key], suites=[suite(key, ["unit::ok"])])
                verify_shard_arguments(report, "windows")
                bad = dict(report, args=[*args, "extra"])
                with self.assertRaisesRegex(ValueError, "arguments differ"):
                    verify_shard_arguments(bad, "windows")

    def test_missing_windows_shard(self):
        shards = shard_reports("windows")
        del shards["ui-asr"]
        with self.assertRaisesRegex(ValueError, "Windows shard artifact"):
            verify_shards(shards, "windows")

    def test_reduced_matrices_require_exact_artifacts(self):
        for job, selected in (("windows", ["ui-asr"]), ("linux", ["dev-asr", "baseline"])):
            with self.subTest(job=job):
                full = shard_reports(job)
                reduced = {name: full[name] for name in selected}
                verify_shards(reduced, job, selected)
                for artifacts in ({}, full, {name: full[name] for name in selected[1:]}):
                    with self.assertRaisesRegex(ValueError, "shard artifact"):
                        verify_shards(artifacts, job, selected)
                with self.assertRaisesRegex(ValueError, "invalid expected"):
                    verify_shards({}, job, [])

    def test_reduced_matrices_require_stable_ui_and_tasks_stress_reports(self):
        for job, selected, shard, command in (
            ("linux", ["dev-asr", "baseline"], "baseline", "stable_ui"),
            ("windows", ["ui-asr"], "ui-asr", "stress_bin"),
        ):
            with self.subTest(job=job):
                full = shard_reports(job)
                reduced = {name: full[name] for name in selected}
                reduced[shard] = [report for report in reduced[shard] if report["command"] != command]
                with self.assertRaisesRegex(ValueError, "missing, duplicate or misplaced"):
                    verify_shards(reduced, job, selected)

    def test_stable_ui_witnesses_must_run(self):
        report = next(report for report in shard_reports("linux")["baseline"]
                      if report["command"] == "stable_ui")
        verify_shard_arguments(report, "linux")
        key = report["expected"][0]
        for selected, ignored in ((STABLE_UI_CASES[:1], []), (STABLE_UI_CASES, STABLE_UI_CASES[:1])):
            report["suites"] = [suite(key, selected, ignored)]
            with self.assertRaisesRegex(ValueError, "Stable UI tests missing or ignored"):
                verify([report], {"stable_ui": ""})

    def test_misplaced_windows_command(self):
        shards = shard_reports("windows")
        shards["library-asr"].extend(shards["ui-asr"])
        shards["ui-asr"] = []
        with self.assertRaisesRegex(ValueError, "misplaced Windows command"):
            verify_shards(shards, "windows")

    def test_windows_recovery_modules_must_run(self):
        shards = shard_reports("windows")
        report = shards["library-asr"][0]
        for case in RECOVERY_CASES:
            for selected, ignored in (([case], []), (RECOVERY_CASES, [case])):
                report["suites"] = [suite(report["expected"][0], [*ANNOTATION_SOURCE_WITNESSES, *selected], ignored)]
                with self.assertRaisesRegex(ValueError, "recovery tests missing or ignored"):
                    verify_shards(shards, "windows")

    def test_annotation_source_witnesses_must_run(self):
        for job, shard, command in (
            ("linux", "stable-asr", "stable"),
            ("linux", "dev-asr", "dev"),
            ("windows", "library-asr", "dev_lib"),
        ):
            shards = shard_reports(job)
            verify_shards(shards, job)
            report = next(r for r in shards[shard] if r["command"] == command)
            base = list(report["suites"][0]["selected"])
            for witness in ANNOTATION_SOURCE_WITNESSES:
                with self.subTest(command=command, witness=witness, mode="missing"):
                    report["suites"] = [suite(report["expected"][0], [n for n in base if n != witness])]
                    with self.assertRaisesRegex(ValueError, "annotation source witnesses missing or ignored"):
                        verify_shards(shards, job)
                with self.subTest(command=command, witness=witness, mode="ignored"):
                    report["suites"] = [suite(report["expected"][0], base, [witness])]
                    with self.assertRaisesRegex(ValueError, "annotation source witnesses missing or ignored"):
                        verify_shards(shards, job)

    def test_every_filter_must_run_a_test(self):
        key = ["sidenote", "lib", "sidenote", "dev"]
        names = ["core::a::tests::one", "core::b::tests::two"]
        for tail, ignored, dead in (
            (["core::a::", "core::b::tests::two"], [], None),
            (["--skip=core::gone", "core::a::"], [], None),
            (["core::a::", "core::gone::"], [], "core::gone::"),
            (["core::a::", "core::b::"], names[1:], "core::b::"),
            (["--exact", *names], [], None),
            (["--exact", names[0], "core::b::tests::"], [], "core::b::tests::"),
        ):
            with self.subTest(tail=tail, ignored=ignored):
                report = dict(command="no_asr", args=["--features", "dev", "--", *tail], status=0,
                              expected=[key], suites=[suite(key, names, ignored)])
                if dead is None:
                    verify([report], {"no_asr": "dev"})
                else:
                    with self.assertRaisesRegex(ValueError, f"run no test: {dead}$"):
                        verify([report], {"no_asr": "dev"})

    def test_windows_filter_change_with_consistent_outcomes(self):
        name = "core::meeting_evidence::speech_host_tests::speech_host_without_runtime_does_not_consume_a_local_attempt"
        args = ["--locked", "--features", "dev", "-p", "sidenote", "--lib", "--", name]
        commands = {"no_asr": "dev"}
        key = ["sidenote", "lib", "sidenote", "dev"]
        report = dict(command="no_asr", args=args, status=0, expected=[key], suites=[suite(key, [name])])
        verify_shard_arguments(report, "windows")
        for replacement, selected in (("unit::other", ["unit::other"]), (name + "_typo", [])):
            with self.subTest(selected=selected):
                report.update(args=[*args[:-1], replacement], suites=[suite(key, selected)])
                if selected:
                    verify([report], commands)
                else:
                    with self.assertRaisesRegex(ValueError, "run no test"):
                        verify([report], commands)
                with self.assertRaisesRegex(ValueError, "arguments differ"):
                    verify_shard_arguments(report, "windows")

    def test_windows_coverage(self):
        check = MODULE["verify_windows_coverage"]
        key = ["sidenote", "lib", "sidenote", "dev"]
        target = "sidenote/lib/sidenote"
        compiled = ["a::shared", "a::on_windows", "a::on_linux", "a::left_out"]
        windows = dict(command="dev_lib", suites=[
            dict(suite(key, ["a::shared", "a::on_windows"]), compiled=compiled)])
        linux = dict(command="dev", suites=[suite([*key[:3], "asr-runtime"], ["a::shared", "a::on_linux"])])
        listed_out = {target: {"a::left_out": "needs a model"}}
        self.assertEqual(check([windows], [linux], listed_out, full_run=True), 1)

        with self.assertRaisesRegex(ValueError, f"no CI job runs:\n  {target} a::left_out$"):
            check([windows], [linux], {}, full_run=True)
        with self.assertRaisesRegex(ValueError, f"no CI job runs:\n  {target} a::on_linux$"):
            check([windows], [], listed_out, full_run=True)
        for pattern in ("a::", "a::left_", "a::*"):
            with self.subTest(pattern=pattern), self.assertRaisesRegex(ValueError, "no CI job runs"):
                check([windows], [linux], {target: {pattern: "needs a model"}}, full_run=True)
        with self.assertRaisesRegex(ValueError, "no CI job runs"):
            check([windows], [linux], {"sidenote/bin/sidenote": listed_out[target]}, full_run=True)
        with self.assertRaisesRegex(ValueError, "has no reason"):
            check([windows], [linux], {target: {"a::left_out": " "}}, full_run=True)

        for stale in ("a::on_windows", "a::on_linux", "a::deleted"):
            for full_run in (True, False):
                with self.subTest(stale=stale, full_run=full_run), \
                        self.assertRaisesRegex(ValueError, f"not needed:\n  {target} {stale}$"):
                    check([windows], [linux], {target: {**listed_out[target], stale: "old"}}, full_run=full_run)
        elsewhere = {**listed_out, "sidenote/test/other": {"b::ignored": "needs a model"}}
        check([windows], [linux], elsewhere)
        with self.assertRaisesRegex(ValueError, "not needed"):
            check([windows], [linux], elsewhere, full_run=True)

        ignored = dict(command="dev_lib", suites=[
            dict(suite(key, compiled[:2] + ["a::left_out"], ["a::left_out"]), compiled=compiled)])
        check([ignored], [linux], listed_out, full_run=True)
        with self.assertRaisesRegex(ValueError, "no CI job runs"):
            check([ignored], [linux], {}, full_run=True)
        for broken in (compiled[:1], None):
            row = suite(key, ["a::shared", "a::on_windows"])
            if broken is not None:
                row["compiled"] = broken
            with self.assertRaisesRegex(ValueError, "incomplete compiled test list"):
                check([dict(command="dev_lib", suites=[row])], [linux], listed_out)

    def test_linux_shards_complete(self):
        verify_shards(shard_reports("linux"), "linux")

    def test_linux_shards_reject_missing_or_misplaced_commands(self):
        shards = shard_reports("linux")
        with self.assertRaisesRegex(ValueError, "Linux shard artifact"):
            verify_shards({name: reports for name, reports in shards.items() if name != "dev-asr"}, "linux")
        shards["baseline"].extend(shards["dev-asr"])
        shards["dev-asr"] = []
        with self.assertRaisesRegex(ValueError, "misplaced Linux command"):
            verify_shards(shards, "linux")

    def test_linux_filter_change_with_consistent_outcomes(self):
        name = "ui::ask_switch_tests::a_fallback_answer_through_the_real_ask_names_the_helper_that_answered_and_survives_reload"
        args = ["--locked", "-p", "sidenote", "--lib", "--bin", "sidenote", "--", "core::agent_tools::",
                "core::ask_options::", "core::meeting_watch::", name]
        key = ["sidenote", "bin", "sidenote", "default"]
        report = dict(command="desktop", args=args, status=0, expected=[key], suites=[suite(key, [name])])
        verify_shard_arguments(report, "linux")
        report.update(args=[*args[:args.index("--") + 1], name + "_typo"], suites=[suite(key, [])])
        with self.assertRaisesRegex(ValueError, "run no test"):
            verify([report], {"desktop": ""})
        with self.assertRaisesRegex(ValueError, "arguments differ"):
            verify_shard_arguments(report, "linux")


if __name__ == "__main__":
    unittest.main()
