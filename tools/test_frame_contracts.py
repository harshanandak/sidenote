"""Synthetic tests of the frame runner. No executable is launched."""
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import render_settings_build as runner
from frame_contracts import MATRIX, OUTPUTS, assert_composed, load_contract, sha256


def case(size=(390, 780), scale=1.25, theme="dark"):
    return dict(issue=666, nx_frames=["synthetic"], fixture_revision="synthetic-v1",
                fixture_sha256="a" * 64, size=list(size), scale=scale, theme=theme,
                scene="screens-summary", state="idle", events=[], at=0.5,
                geometry="adapted", expected=[dict(key="field", rect=[4, 8, 60, 20])],
                relationships=[], crop=[4, 8, 60, 20], outputs=OUTPUTS)


def png(path, width, height):
    def chunk(tag, data):
        return (struct.pack(">I", len(data)) + tag + data
                + struct.pack(">I", zlib.crc32(tag + data)))

    path.write_bytes(b"\x89PNG\r\n\x1a\n"
                     + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(bytes((width + 1) * height)))
                     + chunk(b"IEND", b""))


class ContractRunnerTests(unittest.TestCase):
    def test_preserves_exact_viewport_at_125_percent(self):
        for size, physical in [((1320, 820), (1650, 1025)), ((390, 780), (488, 975))]:
            with self.subTest(size=size), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                args = runner.contract_render_args(case(size), root)
                self.assertEqual(args[args.index("--size") + 1], f"{size[0]}x{size[1]}")
                self.assertEqual(args[args.index("--scale") + 1], "1.25")
                receipt = self.write_frame(root, case(size), physical)
                assert_composed(root, receipt)
                receipt = self.write_frame(root, case(size), (size[0], size[1]))
                with self.assertRaisesRegex(ValueError, "dimensions"):
                    assert_composed(root, receipt)

    def test_rejects_missing_png_stale_tree_and_skipped_scene(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            receipt = self.write_frame(root, case(), (488, 975))
            (root / OUTPUTS["png"]).unlink()
            with self.assertRaisesRegex(ValueError, "png"):
                assert_composed(root, receipt)
            receipt = self.write_frame(root, case(), (488, 975))
            stale_tree = json.loads((root / OUTPUTS["tree"]).read_text(encoding="utf-8"))
            stale_tree["t"] = 0
            (root / OUTPUTS["tree"]).write_text(json.dumps(stale_tree), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "tree"):
                assert_composed(root, receipt)
            receipt["returncode"] = 2
            with self.assertRaisesRegex(ValueError, "failed or skipped"):
                assert_composed(root, receipt)
            with patch.object(sys, "argv", ["render", "--contract", "ask",
                                            "--allow-missing-scenes", "--validate-only"]):
                with self.assertRaises(SystemExit) as exit_status:
                    runner.main()
            self.assertEqual(exit_status.exception.code, 2)

            frame = dict(case(), scene="settings-general")
            exe = root / "fixture.exe"
            exe.write_bytes(b"synthetic executable identity")
            output = root / "runs"

            def render_child(args, **options):
                destination = Path(args[args.index("--snap") + 1]).parent
                self.assertEqual(args[args.index("--size") + 1], "390x780")
                self.assertEqual(args[args.index("--scale") + 1], "1.25")
                self.write_frame(destination, frame, (488, 975))
                return subprocess.CompletedProcess(args, 0)

            with (patch.object(runner, "EXE", exe),
                  patch.object(runner, "gnu_bin", return_value=root),
                  patch.object(runner, "hash_bytes") as fixture_hash,
                  patch.object(runner, "load_contract", return_value=dict(
                      version=1, sha256="b" * 64, cases=[frame])),
                  patch.object(subprocess, "run", side_effect=render_child) as child):
                fixture_hash.return_value.hexdigest.return_value = frame["fixture_sha256"]
                runner.render_contract("ask", output)
                child.side_effect = None
                child.return_value = subprocess.CompletedProcess([], 2)
                with self.assertRaises(RuntimeError):
                    runner.render_contract("ask", output)
            self.assertEqual(len(list(output.iterdir())), 2)
            self.assertEqual(len(list(output.glob("*/manifest.json"))), 1)

    def test_each_registered_screen_has_composed_cases(self):
        self.assertEqual(set(runner.FRAME_CONTRACTS), {"saved-meeting", "ask", "live-pill"})
        with tempfile.TemporaryDirectory() as directory:
            for screen, path in runner.FRAME_CONTRACTS.items():
                with self.subTest(screen=screen):
                    self.assertEqual(path.name, f"{screen}.json")
                    contract = Path(directory) / path.name
                    cases = [case(size, scale, theme) for size, scale, theme in MATRIX]
                    for rows in ([], cases[:-1], cases):
                        contract.write_text(json.dumps(dict(version=1, cases=rows)), encoding="utf-8")
                        if rows == cases:
                            self.assertEqual(load_contract(contract)["cases"], cases)
                        else:
                            with self.assertRaisesRegex(ValueError, "cases|matrix"):
                                load_contract(contract)

    def write_frame(self, root, frame, physical):
        png(root / OUTPUTS["png"], *physical)
        png(root / OUTPUTS["crop"], 75, 25)
        (root / OUTPUTS["tree"]).write_text(json.dumps(dict(
            viewport=frame["size"], scale=frame["scale"], dark_system=True,
            t=frame["at"], warnings=[], elements=[dict(key="field", rect=[4, 8, 60, 20])],
        )), encoding="utf-8")
        return dict(case=frame, returncode=0,
                    artifacts={key: sha256(root / name) for key, name in OUTPUTS.items()})


if __name__ == "__main__":
    unittest.main()
