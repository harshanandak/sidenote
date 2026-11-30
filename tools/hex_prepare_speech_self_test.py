"""Offline archive boundary and SoundFile-call fixtures for speech preparation."""

import gzip
import hashlib
import importlib.util
import io
from pathlib import Path
import struct
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock
import wave


if sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 11):
    raise SystemExit("Speech preparation fixtures require CPython 3.11.")

SPEC = importlib.util.spec_from_file_location("hex_prepare_speech", Path(__file__).with_name("hex_prepare_speech.py"))
speech = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(speech)
MEMBER = "test/123.wav"
SAMPLES = [0.0, -0.5, 0.5]


def fixture_wav():
    data = io.BytesIO()
    with wave.open(data, "wb") as wav:
        wav.setparams((1, 2, 16000, 0, "NONE", "not compressed"))
        wav.writeframes(struct.pack("<hhh", 0, -16384, 16384))
    return data.getvalue()


class SpeechPreparation(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.stage = Path(folder.name)
        self.archive = self.stage / speech.ARCHIVE_NAME
        self.output = self.stage / speech.WAV_NAME
        self.wav = fixture_wav()
        wav_size = mock.patch.object(speech, "FROZEN_WAV_BYTES", len(self.wav))
        wav_size.start()
        self.addCleanup(wav_size.stop)
        self.decoder = mock.MagicMock(samplerate=16000, channels=1, frames=len(SAMPLES))
        self.decoder.__enter__.return_value = self.decoder
        self.decoder.read.return_value = SAMPLES
        self.codec = SimpleNamespace(
            SoundFile=mock.Mock(return_value=self.decoder),
            write=mock.Mock(side_effect=lambda target, *args, **kwargs: target.write(self.wav)),
        )
        module_patch = mock.patch.dict(sys.modules, {"soundfile": self.codec})
        module_patch.start()
        self.addCleanup(module_patch.stop)

    def write_archive(self, *members):
        with tarfile.open(self.archive, "w:gz", format=tarfile.USTAR_FORMAT) as output:
            for name, kind in members:
                item = tarfile.TarInfo(name)
                item.type = kind
                if kind == tarfile.REGTYPE:
                    data = self.wav if name == MEMBER else b"different member"
                    item.size = len(data)
                    output.addfile(item, io.BytesIO(data))
                else:
                    item.linkname = MEMBER
                    output.addfile(item)

    def pins(self):
        compressed = self.archive.read_bytes()
        return dict(
            archive_member=MEMBER,
            archive_bytes=len(compressed),
            archive_sha256=hashlib.sha256(compressed).hexdigest(),
            normalized_wav_sha256=hashlib.sha256(self.wav).hexdigest(),
        )

    def refuse(self, message, pins=None):
        with self.assertRaisesRegex(ValueError, message):
            speech.prepare_speech(self.stage, self.pins() if pins is None else pins)
        self.assertFalse(self.output.exists())

    def test_preserves_recipe_and_writes_only_matching_wav(self):
        self.write_archive(("test/999.wav", tarfile.REGTYPE), (MEMBER, tarfile.REGTYPE))
        speech.prepare_speech(self.stage, self.pins())
        self.assertEqual(self.output.read_bytes(), self.wav)
        self.assertEqual(self.codec.SoundFile.call_args.args[0].getvalue(), self.wav)
        self.decoder.read.assert_called_once_with(dtype="float32")
        self.codec.write.assert_called_once_with(mock.ANY, SAMPLES, 16000, format="WAV", subtype="PCM_16")
        with self.assertRaises(FileExistsError):
            speech.prepare_speech(self.stage, self.pins())
        self.assertEqual(self.output.read_bytes(), self.wav)

    def test_rejects_changed_archive_before_decoding(self):
        self.write_archive((MEMBER, tarfile.REGTYPE))
        pins = self.pins()
        original = self.archive.read_bytes()
        self.archive.write_bytes(original[:-1] + bytes((original[-1] ^ 1,)))
        self.refuse("archive SHA-256 mismatch", pins)
        self.archive.write_bytes(original[:-1])
        self.refuse("archive size mismatch", pins)
        self.archive.write_bytes(original + b"x")
        self.refuse("archive size mismatch", pins)
        self.codec.SoundFile.assert_not_called()

    def test_rejects_missing_and_duplicate_exact_member(self):
        self.write_archive(("Test/123.wav", tarfile.REGTYPE))
        self.refuse("member is missing")
        self.write_archive((MEMBER, tarfile.REGTYPE), (MEMBER, tarfile.REGTYPE))
        self.refuse("Duplicate pinned speech member")
        self.codec.SoundFile.assert_not_called()

    def test_rejects_links_and_unsafe_member_paths(self):
        for name in ("/test/123.wav", "test/../123.wav", "C:/test/123.wav", "test\\123.wav"):
            with self.subTest(name=name):
                self.write_archive((MEMBER, tarfile.REGTYPE), (name, tarfile.REGTYPE))
                self.refuse("Unsafe archive member path")
        for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
            with self.subTest(kind=kind):
                self.write_archive((MEMBER, kind))
                self.refuse("Unsupported archive member type")
        self.codec.SoundFile.assert_not_called()

    def test_checks_member_size_before_reading_payload(self):
        entry = tarfile.TarInfo(MEMBER)
        entry.size = speech.MAX_MEMBER_BYTES + 1
        self.archive.write_bytes(gzip.compress(entry.tobuf()))
        self.refuse("Archive member exceeds its byte cap")
        self.codec.SoundFile.assert_not_called()

    def test_rejects_extension_headers_before_reading_payload(self):
        for kind in (tarfile.XHDTYPE, tarfile.GNUTYPE_LONGNAME, tarfile.GNUTYPE_SPARSE):
            with self.subTest(kind=kind):
                entry = tarfile.TarInfo(MEMBER)
                entry.type, entry.size = kind, tarfile.BLOCKSIZE
                self.archive.write_bytes(gzip.compress(entry.tobuf(format=tarfile.GNU_FORMAT)))
                self.refuse("Unsupported archive member type")
        self.codec.SoundFile.assert_not_called()

    def test_caps_decompressed_bytes_and_member_count(self):
        self.write_archive(("test/999.wav", tarfile.REGTYPE), (MEMBER, tarfile.REGTYPE))
        with mock.patch.object(speech, "MAX_UNPACKED_BYTES", tarfile.BLOCKSIZE):
            self.refuse("Uncompressed archive exceeds its byte cap")
        with mock.patch.object(speech, "MAX_MEMBERS", 1):
            self.refuse("Archive exceeds its member count cap")
        self.codec.SoundFile.assert_not_called()

    def test_rejects_wrong_channel_rate_or_frame_count_before_decode(self):
        self.write_archive((MEMBER, tarfile.REGTYPE))
        for field, value in (("channels", 2), ("samplerate", 8000), ("frames", speech.MAX_FRAMES + 1)):
            with self.subTest(field=field), mock.patch.object(self.decoder, field, value):
                self.refuse("must be bounded mono audio at 16 kHz")
        self.decoder.read.assert_not_called()

    def test_rejects_normalized_wav_hash_mismatch_before_output(self):
        self.write_archive((MEMBER, tarfile.REGTYPE))
        pins = self.pins()
        pins["normalized_wav_sha256"] = hashlib.sha256(self.wav[:-1] + b"x").hexdigest()
        self.refuse("Normalized speech WAV SHA-256 mismatch", pins)
        self.codec.write.assert_called_once()

    def test_rejects_short_encoded_wav_before_output(self):
        self.write_archive((MEMBER, tarfile.REGTYPE))
        short = self.wav[:-1]
        pins = self.pins()
        pins["normalized_wav_sha256"] = hashlib.sha256(short).hexdigest()
        self.codec.write.side_effect = lambda target, *args, **kwargs: target.write(short)
        self.refuse("Normalized speech WAV size mismatch", pins)

    def test_deadline_during_archive_hashing(self):
        self.write_archive((MEMBER, tarfile.REGTYPE))
        with mock.patch.object(speech.time, "monotonic", side_effect=(0, 120)):
            with mock.patch.object(speech, "read_archive_member", wraps=speech.read_archive_member) as read:
                self.refuse("Speech preparation deadline expired")
                read.assert_not_called()

    def test_deadline_during_inflated_reading(self):
        self.write_archive((MEMBER, tarfile.REGTYPE))
        read = speech.read_archive_member
        with mock.patch.object(speech.time, "monotonic", return_value=0) as clock:
            def start_inflating(*args):
                clock.return_value = 120
                return read(*args)

            with mock.patch.object(speech, "read_archive_member", side_effect=start_inflating):
                self.refuse("Speech preparation deadline expired")
            self.codec.SoundFile.assert_not_called()

    def test_deadline_before_output(self):
        self.write_archive((MEMBER, tarfile.REGTYPE))
        with mock.patch.object(speech.time, "monotonic", return_value=0) as clock:
            def finish_encoding(target, *args, **kwargs):
                clock.return_value = 120
                target.write(self.wav)

            self.codec.write.side_effect = finish_encoding
            self.refuse("Speech preparation deadline expired")
            self.codec.write.assert_called_once()


if __name__ == "__main__":
    diagnostics = io.StringIO()
    result = unittest.TextTestRunner(stream=diagnostics).run(unittest.defaultTestLoader.loadTestsFromTestCase(SpeechPreparation))
    if not result.wasSuccessful():
        sys.stderr.write(diagnostics.getvalue())
        raise SystemExit(1)
    print("ok qualification.prepare.speech_normalization")
