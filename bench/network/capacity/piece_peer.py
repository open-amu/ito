"""Keep the last piece unavailable until the first has been played and uploaded."""

import struct
import time

from check import require
from paced import BLOCK, _block


def handshake(stream, send, topic, peer, *, receiver):
    header = stream.read(68)
    require(header[:20] == b"\x13BitTorrent protocol" and header[28:] == topic + peer,
            "unexpected piece trial handshake")
    identity = b"-ITEST0-mnopqrstuvwx" if receiver else b"-ITEST0-abcdefghijkl"
    send(header[:20] + bytes(8) + topic + identity)
    if receiver:
        send(struct.pack("!IBB", 2, 5, 0))


def frame(stream, deadline):
    header = stream.read(4)
    require(len(header) == 4, "missing peer frame")
    size, = struct.unpack("!I", header)
    require(size <= BLOCK + 9, "oversized peer frame")
    body = stream.read(size)
    require(len(body) == size and time.monotonic() < deadline, "incomplete or late peer frame")
    return body


def deliver(stream, send, width, available, *, prepared=None):
    """Each aligned block has one immediate response. Reject partial coverage."""
    deadline = time.monotonic() + 45
    seen = set()
    start = None
    while len(seen) * BLOCK != len(available) * width:
        body = frame(stream, deadline)
        if body[:1] != b"\x06":
            continue
        require(len(body) == 13, "unexpected request length")
        _, index, begin, count = struct.unpack("!BIII", body)
        require(index in available and begin < width and count == BLOCK and not begin % BLOCK,
                "request outside the offered blocks")
        offset = index * width + begin
        require(offset not in seen, "duplicate request")
        seen.add(offset)
        if start is None:
            start = time.monotonic_ns()
        if prepared is None:
            send(struct.pack("!IBII", 9 + BLOCK, 7, index, begin) + _block(offset))
        else:
            send(prepared[offset // BLOCK])
    return start


def receive_upload(stream, send, width):
    send(struct.pack("!IB", 1, 2))  # interested
    deadline = time.monotonic() + 45
    requested = False
    offset = width - BLOCK
    for _ in range(32):
        body = frame(stream, deadline)
        if body == b"\x01" and not requested:
            send(struct.pack("!IBIII", 13, 6, 0, offset, BLOCK))
            requested = True
        elif body[:1] == b"\x07":
            require(requested and body == struct.pack("!BII", 7, 0, offset) + _block(offset),
                    "unsolicited or incorrect upload")
            return
        elif body[:1] in (b"\x00", b"\x10"):
            raise ValueError("peer upload refused")
    raise ValueError("missing upload")
