"""Assert the packaged layout includes sidenote-asr.exe beside sidenote.exe.

The runtime looks the worker up beside the app executable
(src/recorder.rs: current_exe().with_file_name(ASR_WORKER_NAME)), so every
packing path must carry the MSVC-built sidenote-asr.exe in the same folder:
the packer stage, the release workflow's package and proof jobs, the local
release wrapper, and the install proof's bundle checks. Fails otherwise.
"""

from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parent.parent


def read(relative):
    return (ROOT / relative).read_text(encoding="utf-8")


class PackReleaseAsr(unittest.TestCase):
    def test_packer_requires_and_stages_asr_exe(self):
        pack = read("tools/pack_release.ps1")
        self.assertRegex(pack, r"if \(-not \$AsrExe\) \{ throw")
        self.assertRegex(pack, r"Copy-Item.*\$AsrExe.*sidenote-asr\.exe")
        # The worker must land in the same stage folder as sidenote.exe.
        self.assertRegex(pack, r'-Destination "\$stage/sidenote-asr\.exe"')
        self.assertRegex(pack, r'-Destination "\$stage/sidenote\.exe"')

    def test_release_workflow_builds_asr_for_every_packing_job(self):
        workflow = read(".github/workflows/release.yml")
        self.assertIn("cargo build --release --locked --target x86_64-pc-windows-msvc", workflow)
        self.assertIn("SIDENOTE_ASR_EXE=", workflow)
        # Anchored MSVC build steps: defined once in the package job and
        # reused by the update-proof and exact-package-proof jobs, whose
        # local packs go through the same fail-closed packer.
        self.assertIn("&asr-msvc-build", workflow)
        self.assertGreaterEqual(workflow.count("*asr-msvc-build"), 2)

    def test_local_release_wrapper_forwards_asr_exe(self):
        wrapper = read("tools/release_pack.ps1")
        self.assertRegex(wrapper, r"\$AsrExe\s*=\s*\$env:SIDENOTE_ASR_EXE")
        self.assertIn("'-AsrExe', $AsrExe", wrapper)

    def test_install_proof_requires_worker_in_package_and_install(self):
        proof = read("tools/release_update_proof.ps1")
        self.assertRegex(proof, r"\\Alib/\[\^/\]\+/sidenote-asr\\\.exe\\z")
        self.assertIn("'sidenote-asr.exe'", proof)

    def test_runtime_lookup_is_beside_app_exe(self):
        recorder = read("src/recorder.rs")
        self.assertIn('"sidenote-asr.exe"', recorder)
        self.assertRegex(recorder, r"current_exe\(\)\s*\.ok\(\)\?\s*\.with_file_name\(ASR_WORKER_NAME\)")


if __name__ == "__main__":
    unittest.main()
