"""Cache the synthetic torrent, never its payload. Refuse damaged cache entries."""

import hashlib
import os
from pathlib import Path
import re
import subprocess
import tempfile

MIB = 1 << 20
GIB = 1 << 30


def check(condition):
    if not condition:
        raise ValueError("invalid throughput evidence")


def validate(piece_bytes, length):
    check(piece_bytes in (MIB, 4 * MIB) and 0 < length <= 384 * GIB)
    # Even the controlled route enforces the production 4 MiB metainfo cap.
    check(1 + (length - 1) // piece_bytes <= 200_000)


def digest(path):
    hasher = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(MIB), b""):
            hasher.update(block)
    return hasher.hexdigest()


def check_split(count, length):
    check(type(count) is int and 2 <= count <= 256)
    check(length in (4 * GIB, 1792 * MIB) and length % (count * MIB) == 0)


def prepare_fixture(native: Path, fixtures: Path, piece_bytes: int, length: int, *, count=1):
    """Call before a round to keep one-time hash generation outside resource totals."""
    validate(piece_bytes, length)
    if count != 1:
        check(piece_bytes == MIB)
        check_split(count, length)
    fixtures.mkdir(mode=0o700, parents=True, exist_ok=True)
    suffix = f"-{count}" if count > 1 else ""
    slot = fixtures / f"position-v1-{piece_bytes}-{length}{suffix}"
    if not slot.exists():
        with tempfile.TemporaryDirectory(dir=fixtures) as temporary:
            directory = Path(temporary)
            output = directory / "sample.torrent"
            command = [native.resolve(strict=True), "window", "fixture", str(piece_bytes),
                       str(length), output.resolve()]
            if count > 1:
                command.append(str(count))
            full = subprocess.check_output(command, timeout=1800, text=True, cwd=directory).strip()
            check(not output.is_symlink() and 0 < output.stat().st_size <= 4 * MIB)
            check(re.fullmatch(r"[a-f0-9]{64}" if length <= 16 * GIB else "partial", full))
            (directory / "digests").write_text(digest(output) + " " + full, encoding="ascii")
            os.rename(directory, slot)
    metadata = slot / "sample.torrent"
    hashes = slot / "digests"
    check(not slot.is_symlink() and not metadata.is_symlink() and not hashes.is_symlink())
    check(0 < metadata.stat().st_size <= 4 * MIB and hashes.stat().st_size <= 129)
    expected, full = hashes.read_text(encoding="ascii").split(" ")
    check(re.fullmatch(r"[a-f0-9]{64}" if length <= 16 * GIB else "partial", full))
    check(expected == digest(metadata))
    return metadata.resolve(), full
