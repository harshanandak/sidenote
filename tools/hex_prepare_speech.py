"""Normalize the one frozen public speech member in an admitted staging directory."""

import gzip
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import sys
import tarfile
import time


BASELINE = Path(__file__).resolve().parents[1] / "src/core/meeting_router/production/fleurs_english_baseline.json"
ARCHIVE_NAME = "fleurs-en-us-test.tar.gz"
WAV_NAME = "public-audio.wav"
FROZEN_WAV_BYTES = 397484
MAX_ARCHIVE_BYTES = 512 * 1024**2
MAX_UNPACKED_BYTES = 1024**3
MAX_MEMBER_BYTES = 4 * 1024**2
MAX_MEMBERS = 10_000
RATE = 16_000
MAX_FRAMES = RATE * 30
READ_SIZE = 64 * 1024


def check_deadline(deadline):
    if time.monotonic() >= deadline:
        raise ValueError("Speech preparation deadline expired.")


class BoundedTarStream:
    def __init__(self, stream, deadline):
        self.stream = stream
        self.deadline = deadline
        self.remaining = MAX_UNPACKED_BYTES

    def read(self, size):
        check_deadline(self.deadline)
        if not 0 <= size <= self.remaining:
            raise ValueError("Uncompressed archive exceeds its byte cap.")
        data = self.stream.read(size)
        self.remaining -= len(data)
        return data


class SpeechTarInfo(tarfile.TarInfo):
    @classmethod
    def frombuf(cls, buf, encoding, errors):
        entry = super().frombuf(buf, encoding, errors)
        path = PurePosixPath(entry.name)
        if not entry.name or path.is_absolute() or ".." in path.parts or "\\" in entry.name or ":" in entry.name:
            raise ValueError("Unsafe archive member path.")
        # Reject links and metadata extensions before tarfile can follow or expand them.
        if entry.type not in (tarfile.REGTYPE, tarfile.AREGTYPE, tarfile.DIRTYPE):
            raise ValueError("Unsupported archive member type.")
        if not 0 <= entry.size <= MAX_MEMBER_BYTES or (entry.isdir() and entry.size != 0):
            raise ValueError("Archive member exceeds its byte cap.")
        return entry


def read_archive_member(source, member_name, deadline):
    found = None
    with gzip.GzipFile(fileobj=source) as inflated:
        stream = BoundedTarStream(inflated, deadline)
        with tarfile.open(fileobj=stream, mode="r|", tarinfo=SpeechTarInfo, bufsize=tarfile.BLOCKSIZE) as archive:
            for count, entry in enumerate(archive, 1):
                if count > MAX_MEMBERS:
                    raise ValueError("Archive exceeds its member count cap.")
                if entry.name != member_name:
                    continue
                if found is not None:
                    raise ValueError("Duplicate pinned speech member.")
                if not entry.isfile() or entry.size == 0:
                    raise ValueError("Pinned speech member must be a nonempty regular file.")
                with archive.extractfile(entry) as member:
                    found = member.read(entry.size)
                if len(found) != entry.size:
                    raise ValueError("Pinned speech member is truncated.")
    if found is None:
        raise ValueError("Pinned speech member is missing.")
    return found


def normalize_wav(raw):
    import soundfile

    with soundfile.SoundFile(io.BytesIO(raw)) as source:
        if source.samplerate != RATE or source.channels != 1 or not 0 < source.frames <= MAX_FRAMES:
            raise ValueError("Speech member must be bounded mono audio at 16 kHz.")
        audio = source.read(dtype="float32")
        if len(audio) != source.frames:
            raise ValueError("Decoded speech member is truncated.")
    encoded = io.BytesIO()
    soundfile.write(encoded, audio, RATE, format="WAV", subtype="PCM_16")
    return encoded.getvalue()


def prepare_speech(stage, pins):
    member = pins["archive_member"]
    size = pins["archive_bytes"]
    archive_sha = pins["archive_sha256"]
    wav_sha = pins["normalized_wav_sha256"]
    if not stage.is_absolute() or not re.fullmatch(r"test/[0-9]+\.wav", member):
        raise ValueError("Expected an absolute stage and frozen speech member.")
    if type(size) is not int or not 0 < size <= MAX_ARCHIVE_BYTES:
        raise ValueError("Invalid frozen archive size.")
    if any(not re.fullmatch(r"(?!0{64})[0-9a-f]{64}", value) for value in (archive_sha, wav_sha)):
        raise ValueError("Invalid frozen speech digest.")

    deadline = time.monotonic() + 120
    with (stage / ARCHIVE_NAME).open("rb") as source:
        if os.fstat(source.fileno()).st_size != size:
            raise ValueError("Speech archive size mismatch.")
        digest = hashlib.sha256()
        remaining = size
        while remaining:
            check_deadline(deadline)
            data = source.read(min(READ_SIZE, remaining))
            if not data:
                raise ValueError("Speech archive size mismatch.")
            digest.update(data)
            remaining -= len(data)
        if source.read(1) or digest.hexdigest() != archive_sha:
            raise ValueError("Speech archive SHA-256 mismatch.")
        source.seek(0)
        raw = read_archive_member(source, member, deadline)

    wav = normalize_wav(raw)
    if len(wav) != FROZEN_WAV_BYTES:
        raise ValueError("Normalized speech WAV size mismatch.")
    if hashlib.sha256(wav).hexdigest() != wav_sha:
        raise ValueError("Normalized speech WAV SHA-256 mismatch.")
    check_deadline(deadline)
    path = stage / WAV_NAME
    output = path.open("xb")
    try:
        with output:
            output.write(wav)
    except OSError:
        path.unlink()
        raise


if __name__ == "__main__":
    try:
        if (not sys.flags.isolated or sys.prefix == sys.base_prefix or len(sys.argv) != 2
                or sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 11)):
            raise ValueError("Expected isolated CPython 3.11 in a virtual environment and one stage argument.")
        prepare_speech(Path(sys.argv[1]), json.loads(BASELINE.read_text(encoding="utf-8")))
    except Exception:
        sys.stderr.write("Hex speech preparation failed.\n")
        raise SystemExit(1) from None
