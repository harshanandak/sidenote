"""Focused fixtures for the CI Cargo inventory contract."""

from pathlib import Path
import runpy
import unittest


MODULE = runpy.run_path(str(Path(__file__).with_name("ci_test_inventory.py")))
verify = MODULE["verify"]
outcomes = MODULE["outcomes"]
listed = MODULE["listed"]


def suite(key, selected, ignored=()):
    return {
        "key": key, "selected": list(selected), "ignored": list(ignored), "status": 0,
        "outcomes": [(name, "ignored" if name in ignored else "ok") for name in selected],
        "summaries": [["ok", len(selected) - len(ignored), 0, len(ignored), 0, 0]],
    }


class InventoryContract(unittest.TestCase):
    def setUp(self):
        self.commands = {"stable": "asr-runtime", "desktop": ""}
        lib = ["app", "lib", "app", "asr-runtime"]
        doc = ["app", "doctest", "app", "asr-runtime"]
        bin_key = ["app", "bin", "app"]
        self.reports = [
            dict(command="stable", args=["--features", "asr-runtime"], status=0, expected=[lib, doc],
                 suites=[suite(lib, ["unit::shared", "unit::ignored"], ["unit::ignored"]),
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


if __name__ == "__main__":
    unittest.main()
