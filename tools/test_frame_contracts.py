"""Synthetic tests of the frame runner. No executable is launched."""
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import render_settings_build as runner
from frame_contracts import MATRIX, OUTPUTS, assert_composed, load_contract, sha256, validate_case


def case(size=(390, 780), scale=1.25, theme="dark", **changes):
    return dict(issue=666, nx_frames=["synthetic"], fixture_revision="synthetic-v1",
                fixture_sha256="a" * 64, size=list(size), scale=scale, theme=theme,
                scene="settings-general", state="idle", events=[], at=0.5,
                geometry="adapted", expected=[dict(key="field", rect=[4, 8, 60, 20])],
                relationships=[], crop=[4, 8, 60, 20], outputs=OUTPUTS) | changes


def png(path, width, height, image_data="valid", marker=(0, 0)):
    chunks = [(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)),
              (b"sRGB", bytes(1))]
    if image_data:
        x, y = marker
        # Sub gives the marked row one red pixel. Up copies that row down.
        row = b"\x01" + bytes(x * 4) + b"\x07\0\0\0\xf9\0\0\0" + bytes((width - x - 2) * 4)
        rows = {"valid": bytes((width * 4 + 1) * y) + row
                + (b"\x02" + bytes(width * 4)) * (height - y - 1),
                "blank": bytes((width * 4 + 1) * height), "empty": b""}
        compressed = b"not a zlib stream" if image_data == "corrupt" else zlib.compress(rows[image_data])
        middle = len(compressed) // 2
        chunks.extend((b"IDAT", part) for part in (compressed[:middle], compressed[middle:]))
    chunks.append((b"IEND", b""))
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + b"".join(
        struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
        for tag, data in chunks))


class ContractRunnerTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))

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

    def test_integer_crop_rounds_origin_and_size_at_both_scales(self):
        for scale, physical, region in [(1, (390, 780), (2, 6, 6, 4)),
                                        (1.25, (488, 975), (3, 8, 8, 5))]:
            with self.subTest(scale=scale):
                frame = case(scale=scale, crop=[2, 6, 6, 4])
                validate_case(frame)
                self.check_frame(frame, physical=physical, region=region)
                self.check_frame(frame, physical=physical, region=region, crop_data="blank",
                                 error="crop pixels differ")

    def test_rejects_missing_png_stale_tree_and_skipped_scene(self):
        png_path, tree_path = (self.root / OUTPUTS[key] for key in ("png", "tree"))
        receipt = self.write_frame(self.root, case())
        tree_path.write_text(tree_path.read_text(encoding="utf-8") + "\n", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "stale artifact tree"):
            assert_composed(self.root, receipt)
        png_path.unlink()
        with self.assertRaisesRegex(ValueError, "missing artifact frame.png"):
            assert_composed(self.root, receipt)
        receipt["returncode"] = 2
        with self.assertRaisesRegex(ValueError, "failed or skipped"):
            assert_composed(self.root, receipt)
        with patch.object(sys, "argv", ["render", "--contract", "ask", "--allow-missing-scenes"]):
            with self.assertRaises(SystemExit) as exit_status:
                runner.main()
        self.assertEqual(exit_status.exception.code, 2)

    def test_failed_child_cannot_reuse_a_prior_run(self):
        frame = case()
        exe, output = self.root / "fixture.exe", self.root / "runs"
        exe.touch()
        child_time = frame["at"]

        def render_child(args, **options):
            self.assertEqual(args[args.index("--size") + 1], "390x780")
            self.assertEqual(args[args.index("--scale") + 1], "1.25")
            self.assertEqual([args[args.index(flag) + 1] for flag in ("--at", "--start", "--frames")],
                             ["0.5", "0.5", "1"])
            self.assertTrue(options["creationflags"] & subprocess.CREATE_NO_WINDOW)
            self.assertTrue(options["startupinfo"].dwFlags & subprocess.STARTF_USESHOWWINDOW)
            self.assertEqual(options["startupinfo"].wShowWindow, subprocess.SW_HIDE)
            self.write_frame(Path(args[args.index("--snap") + 1]).parent, frame, t=child_time)
            return subprocess.CompletedProcess(args, 0)

        windows = SimpleNamespace(**(vars(runner.os) | {"name": "nt"}))
        with (patch.object(runner, "os", windows),
              patch.multiple(subprocess, create=True, CREATE_NO_WINDOW=0x08000000,
                             STARTF_USESHOWWINDOW=1, SW_HIDE=0,
                             STARTUPINFO=getattr(subprocess, "STARTUPINFO", lambda: SimpleNamespace(dwFlags=0))),
              patch.object(runner, "EXE", exe), patch.object(runner, "gnu_bin", return_value=self.root),
              patch.object(runner, "hash_bytes") as fixture_hash,
              patch.object(runner, "load_contract", return_value=dict(cases=[frame], version=1, sha256="b" * 64)),
              patch.object(subprocess, "run", side_effect=render_child) as child):
            fixture_hash.return_value.hexdigest.return_value = frame["fixture_sha256"]
            runner.render_contract("ask", output)
            child.side_effect = None
            child.return_value = subprocess.CompletedProcess([], 2)
            with self.assertRaises(RuntimeError):
                runner.render_contract("ask", output)
            child.return_value = subprocess.CompletedProcess([], 0)
            with self.assertRaisesRegex(ValueError, "missing artifact"):
                runner.render_contract("ask", output)
            child_time = 0
            child.side_effect = render_child
            with self.assertRaisesRegex(ValueError, "tree frame metadata"):
                runner.render_contract("ask", output)
        self.assertEqual(len(list(output.iterdir())), 4)
        index, = output.glob("*/manifest.json")
        relative, = json.loads(index.read_text(encoding="utf-8"))
        receipts = list(output.glob("*/*/manifest.json"))
        self.assertEqual(len(receipts), 1)
        manifest, = receipts
        self.assertEqual(manifest, index.parent / relative)
        receipt = json.loads(manifest.read_text(encoding="utf-8"))
        self.assertEqual(receipt["case"], frame)
        assert_composed(manifest.parent, receipt)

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

    def test_rejects_png_without_decodable_pixels(self):
        for image_data in (None, "empty", "corrupt"):
            for artifact in ("image_data", "crop_data"):
                with self.subTest(image_data=image_data, artifact=artifact):
                    self.check_frame(case(), **{artifact: image_data}, error="PNG image data")

    def test_rejects_adjacent_frame_at_half_frame(self):
        self.check_frame(case(at=0.025), t=2 / 60)
        self.check_frame(case(at=0.025), t=1 / 60, error="tree frame metadata")

    def test_rejects_element_fully_clipped_by_ancestor(self):
        frame = case(expected=[dict(key="field", visible=True)])
        field = dict(path="clip/#0/field", key="field", rect=[4, 8, 60, 20], opacity=1)
        clip = dict(path="clip", rect=[0, 0, 8, 10], opacity=1)
        self.check_frame(case(), elements=[field, clip], error="visibility unprovable: clip")
        for change in (dict(rect=[0, 0, 8, 8]), dict(rect=[-10, 0, 8, 10]), dict(opacity=0)):
            with self.subTest(change=change):
                self.check_frame(frame, elements=[field, clip | change],
                                 error="expected one matching element|visibility unprovable")
        for incomplete in (dict(path="clip", rect=clip["rect"]), clip | dict(rect=[0, 0, 8, float("nan")])):
            with self.subTest(incomplete=incomplete):
                self.check_frame(frame, elements=[field, incomplete], error="invalid visibility geometry")
        self.check_frame(frame, elements=[field, clip, dict(field, path="other/field", opacity=0)],
                         error="duplicate key")

    def test_rejects_circular_clip_without_exported_shape(self):
        # Rune exports the same bounds with or without clip_rounded(50).
        clip = dict(path="clip", key="clip", rect=[0, 0, 100, 100], opacity=1)
        field = dict(path="clip/field", key="field", rect=[0, 0, 5, 5], opacity=1)
        self.check_frame(case(expected=[dict(key="field", visible=True)]),
                         elements=[clip, field], error="visibility unprovable: clip")

    def test_rect_and_relationships_use_viewport_intersection(self):
        frame = case((8, 10), 1, crop=[1, 2, 4, 4])
        field = dict(path="field", key="field", rect=[4, 8, 60, 20], opacity=1)
        anchor = dict(path="anchor", key="anchor", rect=[0, 0, 8, 10], opacity=1)
        image = dict(physical=(8, 10), region=(1, 2, 4, 4), elements=[field, anchor])
        with self.subTest(check="rect"):
            self.check_frame(frame, **image, error=r"wrong bounds \[4, 8, 4, 2\]")
        frame["expected"] = [dict(key="field", visible=True)]
        frame["relationships"] = [["field", "right", "anchor", "right", 56]]
        with self.subTest(check="relationship"):
            self.check_frame(frame, **image, error="wrong offset 0")
        frame["expected"][0]["rect"] = [4, 8, 4, 2]
        frame["relationships"][0][4] = 0
        self.check_frame(frame, **image)

    def test_layout_claims_use_unclipped_nested_bounds(self):
        elements = [
            dict(path="app", key="app", rect=[0, 0, 390, 780], opacity=1),
            dict(path="app/pane", key="meeting-pane", rect=[0, 10, 390, 800], opacity=1),
            dict(path="app/pane/ask", key="ask-field", rect=[4, 760, 60, 30], opacity=1),
        ]
        compare = ["ask-field", "bottom", "meeting-pane", "bottom", -20]
        frame = case(
            expected=[dict(key="ask-field", layout_rect=[4, 760, 60, 30])],
            relationships=[dict(basis="layout", compare=compare)],
        )
        validate_case(frame)
        with redirect_stdout(StringIO()) as output:
            self.check_frame(frame, elements=elements)
        self.assertIn("layout-only: ask-field", output.getvalue())
        self.assertIn("layout-only: ask-field.bottom to meeting-pane.bottom: offset -20", output.getvalue())

        for claim in (dict(visible=True), dict(rect=[4, 760, 60, 20])):
            with self.subTest(claim=claim):
                combined = dict(frame, expected=[frame["expected"][0] | claim])
                self.check_frame(combined, elements=elements, error="visibility unprovable: app")
        self.check_frame(dict(frame, relationships=[compare]), elements=elements,
                         error="visibility unprovable: app")

        wrong_offset = dict(frame, relationships=[dict(basis="layout", compare=[*compare[:4], 0])])
        self.check_frame(wrong_offset, elements=elements, error="layout-only: .*wrong offset -20")
        wrong_rect = dict(frame, expected=[dict(key="ask-field", layout_rect=[4, 760, 60, 20])])
        self.check_frame(wrong_rect, elements=elements, error="layout-only: .*wrong bounds")
        invalid_rect = [elements[0], elements[1], dict(elements[2], rect=[4, 760, 60, -30])]
        self.check_frame(frame, elements=invalid_rect, error="layout-only: .*invalid exported bounds")

    def test_rejects_malformed_relationship_basis(self):
        compare = ["field", "top", "field", "top", 0]
        for relation in [dict(compare=compare), [*compare, "layout"], *(
            dict(basis=basis, compare=compare) for basis in (None, True, [], "Layout", "visible")
        )]:
            with self.subTest(relation=relation):
                frame = case(relationships=[relation])
                with self.assertRaisesRegex(ValueError, "invalid bounds relationships"):
                    validate_case(frame)
                self.check_frame(frame, error="invalid bounds relationships")

    def test_rejects_fractional_crop_coordinates(self):
        with self.assertRaisesRegex(ValueError, "crop must use integers"):
            validate_case(case(crop=[3.59999999, 8, 60, 20]))

    def check_frame(self, frame, *, error=None, **options):
        receipt = self.write_frame(self.root, frame, **options)
        if error:
            with self.assertRaisesRegex(ValueError, error):
                assert_composed(self.root, receipt)
        else:
            assert_composed(self.root, receipt)

    def write_frame(self, root, frame, physical=(488, 975), region=(5, 10, 75, 25),
                    image_data="valid", crop_data="valid", **overrides):
        x, y, w, h = region
        png(root / OUTPUTS["png"], *physical, image_data=image_data, marker=(x, y))
        png(root / OUTPUTS["crop"], w, h, image_data=crop_data)
        tree = dict(viewport=frame["size"], scale=frame["scale"], dark_system=frame["theme"] == "dark", t=frame["at"],
                    warnings=[], elements=[dict(path="field", key="field", rect=[4, 8, 60, 20], opacity=1)])
        (root / OUTPUTS["tree"]).write_text(json.dumps(tree | overrides), encoding="utf-8")
        return dict(case=frame, returncode=0,
                    artifacts={key: sha256(root / name) for key, name in OUTPUTS.items()})


if __name__ == "__main__":
    unittest.main()
