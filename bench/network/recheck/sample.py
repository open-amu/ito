"""Fixed v1 layout with a retiring boundary in both nonzero groups."""

from hashlib import sha1

MIB = 1 << 20
LENGTH = 64 * MIB
EDGE = 16384


def metainfo(width):
    """Tag every piece distinctly so a shifted or dropped candidate fails verification."""
    if width not in (MIB, 4 * MIB):
        raise ValueError("unsupported piece size")
    sizes = (16 * MIB - EDGE, 32 * MIB, 16 * MIB + EDGE, width)
    files = b"".join(b"d6:lengthi%de4:pathl1:%dee" % (length, number)
                     for number, length in enumerate(sizes))
    block = bytes(range(256)) * (width // 256)
    digests = b"".join(sha1(bytes([piece]) + block[1:]).digest()
                       for piece in range(1 + LENGTH // width))
    return (b"d4:infod5:filesl" + files + b"e4:name7:recheck12:piece lengthi%de6:pieces%d:"
            % (width, len(digests)) + digests + b"ee")
