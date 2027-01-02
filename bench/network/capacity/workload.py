"""Supply one deterministic v1 file entirely within the isolated Linux namespace."""

import hashlib
import struct
import time
from urllib.parse import unquote_to_bytes

from check import require

PIECE = 1 << 20
COUNT = 128
BLOCK = 1 << 14
RATE = 16 << 20
LENGTH = COUNT * PIECE


def piece(index):
    return bytes([index + 1]) * PIECE


def torrent(path, count=COUNT):
    require(count in (32, COUNT), "invalid piece count")
    hashes = b"".join(hashlib.sha1(piece(i)).digest() for i in range(count))
    info = (f"d6:lengthi{count * PIECE}e4:name1:x12:piece lengthi{PIECE}e6:pieces{len(hashes)}:".encode()
            + hashes + b"e")
    path.write_bytes(b"d4:info" + info + b"e")
    return hashlib.sha1(info).digest()


def payload(path, length, *, managed):
    """Only a manual host can count an internal file as the finished download."""
    files = [item for item in path.rglob("*") if item.is_file() and item.stat().st_size == length]
    require(len(files) == 1, "expected one complete file")
    member = files[0]
    if managed:
        # The supervisor owns TMPDIR. The worker retains one fresh output
        # root beneath it and both controlled torrents name a single file x.
        root = member.parent
        require(root.parent == path and member.name == "x" and not member.is_symlink()
                and member.stat().st_nlink == 1 and (root / ".ito-owner").is_file()
                and (root / ".ito").is_dir(), "expected the visible managed file")
    return member


def verify(path, count=COUNT, *, managed=True):
    with payload(path, count * PIECE, managed=managed).open("rb") as stream:
        for index in range(count):
            require(stream.read(PIECE) == piece(index), "incorrect file content")
        require(not stream.read(1), "extra file content")


def announce(tracker, port, topic, *, receiver=None):
    client, _ = tracker.accept()
    with client:
        client.settimeout(15)
        header = bytearray()
        while not header.endswith(b"\r\n\r\n"):
            data = client.recv(4096)
            require(data and len(header) + len(data) <= 8192, "invalid announce")
            header.extend(data)
        line = bytes(header).splitlines()[0]
        prefix = b"GET /announce?info_hash="
        require(line.startswith(prefix) and b"&event=started " in line, "invalid request")
        require(unquote_to_bytes(line[len(prefix):].split(b"&", 1)[0]) == topic, "wrong topic")
        peer = unquote_to_bytes(line.split(b"&peer_id=")[1].split(b"&", 1)[0])
        require(len(peer) == 20, "invalid announced identity")
        ports = (port,) if receiver is None else (port, receiver)
        peers = b"".join(bytes([11, 0, 0, 1]) + struct.pack("!H", number) for number in ports)
        body = f"d8:intervali60e5:peers{len(peers)}:".encode() + peers + b"e"
        client.sendall(f"HTTP/1.1 200 OK\r\nContent-Length: {len(body)}\r\nConnection: close\r\n\r\n".encode()
                       + body)
        return peer


def block(request, seen, count=COUNT):
    require(len(request) == 13, "wrong request length")
    kind, index, offset, size = struct.unpack("!BIII", request)
    require(kind == 6 and index < count and offset < PIECE and offset % BLOCK == 0
            and size == BLOCK and (index, offset) not in seen, "invalid or repeated request")
    seen.add((index, offset))
    return struct.pack("!IBII", 9 + BLOCK, 7, index, offset) + bytes([index + 1]) * BLOCK


def supply(socket, topic, peer, measure, count=COUNT):
    socket.settimeout(15)
    with socket.makefile("rb") as reader:
        header = reader.read(68)
        require(header[:20] == b"\x13BitTorrent protocol" and header[28:] == topic + peer,
                "unexpected handshake")
        socket.sendall(header[:20] + bytes(8) + topic + b"-ITEST0-abcdefghijkl")
        socket.sendall(struct.pack("!IB", 1 + count // 8, 5) + b"\xff" * (count // 8)
                       + struct.pack("!IB", 1, 1))
        seen = set()
        deadline = time.monotonic() + 45
        start = None
        while len(seen) * BLOCK < count * PIECE:
            prefix = reader.read(4)
            require(len(prefix) == 4 and time.monotonic() < deadline, "missing requests")
            length, = struct.unpack("!I", prefix)
            require(length <= 65536, "oversize message")
            data = reader.read(length)
            require(len(data) == length, "truncated message")
            if data[:1] != b"\x06":
                continue
            reply = block(data, seen, count)
            if start is None:
                start = measure()
            due = start["timestamp_ns"] + len(seen) * BLOCK * 1_000_000_000 // RATE
            delay = due - time.monotonic_ns()
            if delay > 0:
                time.sleep(delay / 1_000_000_000)
            socket.sendall(reply)
        return start
