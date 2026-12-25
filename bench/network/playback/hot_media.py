"""Pin the eight-piece v1 workload independently of both readers."""

from .layout import MIB, verify

PIECES = 8
CYCLES = 100
PAIRS = {16384: 6, MIB: 12, 4 * MIB: 6}
PINS = {
    16384: ("2864b2b917f3f156d84c2f8ae72a572bb3ddcbc3125f0eec7601802f94c0e231",
            "96bc6836fdfd8b20d02db860127e752a664078215da20482b2711fc31af7ec8e"),
    MIB: ("aab00f06329c6018bb7eef2eaf6a4b7e69e447f5af8939a8695afb0b94c8ae20",
          "04e4cd92fea887ea341b2984bad5c130b3394058618803a30eea1581057195f5"),
    4 * MIB: ("64e9869ffd904bbaa51693470d3295414e03c31b8a3da56ae993ad2aad3a47b1",
              "b46fa3fed77107bc87c7f007fb6b2f215a203a38531e3c8f6157bf88a861131a"),
}


def forecast():
    sources = PIECES * sum(PAIRS)
    readers = 2 * PIECES * sum(width * count for width, count in PAIRS.items())
    retries = 2 * 2 * PIECES * sum(PAIRS)
    return dict(source_bytes=sources, reader_bytes=readers, retry_bytes=retries,
                max_payload_bytes=sources + readers + retries)


def create(path, width):
    """Write once per width. The private source inode is never a download target."""
    size = PIECES * width
    stripes = [bytes((n + i) % 251 for i in range(256)) for n in range(251)]
    with path.open("xb") as file:
        for i in range(size // 256):
            file.write(stripes[(i * 257 + (i >> 8) + (i >> 16)) % 251])
    path.chmod(0o400)
    verify(path, PINS[width][0], size)
