"""Hash and prepare the external peer's replies before releasing the client."""

import hashlib
import struct

from check import require
from paced import BLOCK, _block


def prepare(count, width):
    """One file per v1 piece. A block's absolute position determines every byte."""
    require(0 < count <= 10_000 and width > 0 and not width % BLOCK, "invalid file geometry")
    names = bytearray()
    hashes = bytearray()
    replies = []
    # A single allocation, released after this trial. Prepare only after
    # spawning the client so the parent buffer cannot inflate its peak RSS.
    packets = memoryview(bytearray(count * (width // BLOCK) * (BLOCK + 13)))
    for index in range(count):
        names.extend(f"d6:lengthi{width}e4:pathl4:{index:04}ee".encode())
        digest = hashlib.sha1()
        for begin in range(0, width, BLOCK):
            data = _block(index * width + begin)
            digest.update(data)
            start = len(replies) * (BLOCK + 13)
            packet = packets[start:start + BLOCK + 13]
            struct.pack_into("!IBII", packet, 0, BLOCK + 9, 7, index, begin)
            packet[13:] = data
            replies.append(packet.toreadonly())
        hashes.extend(digest.digest())
    info = (b"d5:filesl" + names + f"e4:name1:x12:piece lengthi{width}e6:pieces{len(hashes)}:".encode()
            + hashes + b"e")
    return b"d4:info" + info + b"e", hashlib.sha1(info).digest(), replies


def verify(work, count, width):
    """Verify the visible files after the client and all its writers have exited."""
    roots = [item for item in work.iterdir() if not item.is_symlink() and (item / ".ito-owner").is_file()]
    require(len(roots) == 1 and (roots[0] / ".ito").is_dir(), "missing managed root")
    folder = roots[0] / "x"
    require(folder.is_dir() and not folder.is_symlink(), "missing output folder")
    require({path.name for path in folder.iterdir()} == {f"{i:04}" for i in range(count)},
            "wrong output membership")
    checked = 0
    for index in range(count):
        path = folder / f"{index:04}"
        require(not path.is_symlink() and path.is_file() and path.stat().st_nlink == 1,
                "invalid output file")
        with path.open("rb") as stream:
            for _ in range(0, width, BLOCK):
                require(stream.read(BLOCK) == _block(checked), "incorrect output block")
                checked += BLOCK
            require(not stream.read(1), "extra output")
    return checked
