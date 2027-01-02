"""One non-FAST peer measuring actual payload, including replies already in flight."""

import hashlib
import select
import socket
import struct
import time
from collections import Counter, OrderedDict

from check import require
from workload import payload

LENGTH = 32 << 20
SUSTAINED = 1 << 30
BLOCK = 16384
RATE = 4 << 20
GAP_NS = BLOCK * 1_000_000_000 // RATE
BLOCKS = LENGTH // BLOCK
# Each of the 24 aligned reads can introduce at most one new time-critical piece.
MAX_CANCELS = 24
MAX_REQUESTS = BLOCKS * (1 + MAX_CANCELS)


def _block(offset):
    return struct.pack("<I", offset // BLOCK) * (BLOCK // 4)


def _pieces(piece_size, length=None):
    length = LENGTH if length is None else length
    require(length in (LENGTH, 128 << 20, SUSTAINED), "unexpected length")
    require(piece_size in (256 << 10, 1 << 20, 4 << 20), "unexpected piece size")
    return length // piece_size


def torrent(path, piece_size, *, length=None):
    length = LENGTH if length is None else length
    hashes = bytearray()
    for index in range(_pieces(piece_size, length)):
        digest = hashlib.sha1()
        for begin in range(0, piece_size, BLOCK):
            digest.update(_block(index * piece_size + begin))
        hashes.extend(digest.digest())
    info = (f"d6:lengthi{length}e4:name1:x12:piece lengthi{piece_size}e6:pieces{len(hashes)}:".encode()
            + hashes + b"e")
    path.write_bytes(b"d4:info" + info + b"e")
    return hashlib.sha1(info).digest()


def verify(path, *, length=None, managed=True):
    length = LENGTH if length is None else length
    with payload(path, length, managed=managed).open("rb") as stream:
        for offset in range(0, length, BLOCK):
            require(stream.read(BLOCK) == _block(offset), "incorrect file content")
        require(not stream.read(1), "extra file content")


def _handshake(client, topic, peer, count, deadline):
    header = bytearray()
    while len(header) < 68:
        chunk = client.recv(68 - len(header))
        require(chunk and time.monotonic_ns() < deadline, "missing handshake")
        header.extend(chunk)
    require(header[:20] == b"\x13BitTorrent protocol" and header[28:48] == topic and header[48:] == peer,
            "unexpected handshake")
    client.sendall(header[:20] + bytes(8) + topic + b"-ITEST0-abcdefghijkl")
    client.sendall(struct.pack("!IB", 1 + count // 8, 5) + b"\xff" * (count // 8)
                   + struct.pack("!IB", 1, 1))


def _messages(buffer, chunk):
    require(chunk, "peer closed early")
    buffer.extend(chunk)
    while len(buffer) >= 4:
        length, = struct.unpack_from("!I", buffer)
        require(length <= 65536, "oversize message")
        if len(buffer) < length + 4:
            return
        data = buffer[4:length + 4]
        del buffer[:length + 4]
        if data and data[0] == 4:
            require(length == 5, "wrong have length")
            yield struct.unpack("!BI", data)
        elif data and data[0] in (6, 8):
            require(length == 13, "wrong request length")
            yield struct.unpack("!BIII", data)


class _Transfer:
    """The serving call owns one committed reply and one pending slot per offset.

    A cancel removes a queued slot. Only the committed reply can survive it.
    Keep coordinates instead of payload until sendall. Failure discards the queue.
    """

    def __init__(self, piece_size):
        self.piece_size = piece_size
        self.piece_count = _pieces(piece_size)
        self.haves = {}
        self.committed = None
        self.pending = OrderedDict()
        self.active = {}
        self.cancelled = Counter()
        self.covered = set()
        self.requests, self.cancels, self.sends = [], [], []

    def receive(self, kind, index, begin=None, size=None):
        if kind == 4:
            now = time.monotonic_ns()
            require(index < self.piece_count and index not in self.haves, "invalid or repeated have")
            first = index * self.piece_size
            require(all(pos in self.covered for pos in range(first, first + self.piece_size, BLOCK)),
                    "early have")
            self.haves[index] = now
            return
        offset = index * self.piece_size + begin
        require(offset < LENGTH and begin < self.piece_size and begin % BLOCK == 0
                and size == BLOCK, "invalid block")
        record = dict(offset=offset, bytes=BLOCK, timestamp_ns=time.monotonic_ns())
        if kind == 6:
            require(index not in self.haves, "request for verified piece")
            require(offset not in self.active, "repeated request without cancel")
            require(len(self.requests) < MAX_REQUESTS, "request budget")
            request_index = len(self.requests)
            self.requests.append(record)
            self.active[offset] = request_index
            if self.committed is None:
                self.committed = offset, request_index
            else:
                self.pending[offset] = request_index
        else:
            require(offset in self.active, "unmatched cancel")
            require(self.cancelled[offset] < MAX_CANCELS, "block cancellation budget")
            self.cancelled[offset] += 1
            self.cancels.append(dict(record, request_index=self.active.pop(offset),
                                     late=offset not in self.pending))
            self.pending.pop(offset, None)

    def send(self, client):
        offset, request_index = self.committed
        index, begin = divmod(offset, self.piece_size)
        client.sendall(struct.pack("!IBII", 9 + BLOCK, 7, index, begin) + _block(offset))
        sent = time.monotonic_ns()
        self.sends.append(dict(offset=offset, bytes=BLOCK, timestamp_ns=sent, request_index=request_index))
        self.covered.add(offset)
        self.committed = self.pending.popitem(last=False) if self.pending else None
        return sent

    def report(self, start_ns):
        require(len(self.covered) == BLOCKS and not self.pending, "partial coverage")
        require(len(self.haves) == self.piece_count, "incomplete have coverage")
        times = [row["timestamp_ns"] for row in self.sends]
        gap = min(b - a for a, b in zip(times, times[1:]))
        require(times[0] - start_ns >= GAP_NS and gap >= GAP_NS, "payload burst")
        late = sum(row["late"] for row in self.cancels)
        require(len(self.requests) == len(self.sends) + len(self.cancels) - late, "missing reply")
        return dict(start_ns=start_ns, requests=self.requests, cancels=self.cancels, sends=self.sends,
                    have_ns=max(self.haves.values()) - start_ns,
                    request_count=len(self.requests), cancel_count=len(self.cancels), late_cancels=late,
                    repeat_requests=len(self.requests) - BLOCKS, send_count=len(self.sends),
                    payload_bytes=sum(row["bytes"] for row in self.sends), min_gap_ns=gap)


def supply(client, topic, peer, piece_size, start):
    """Borrow the supervisor's socket. Wait for cancels even between sends."""
    deadline = time.monotonic_ns() + 45_000_000_000
    client.settimeout(15)
    client.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    transfer = _Transfer(piece_size)
    _handshake(client, topic, peer, transfer.piece_count, deadline)
    buffer = bytearray()
    start_ns = due = None
    # Non-predictive HAVEs arrive in order with cancels and replacement requests.
    # The last send alone cannot prove that every such frame has reached us.
    while len(transfer.haves) < transfer.piece_count or transfer.committed is not None or buffer:
        now = time.monotonic_ns()
        require(now < deadline, "peer timeout")
        wake = deadline if transfer.committed is None else min(due, deadline)
        if select.select([client], [], [], max(0, wake - now) / 1e9)[0]:
            for message in _messages(buffer, client.recv(4096)):
                transfer.receive(*message)
                if start_ns is None:
                    start_ns = start()
                    require(transfer.requests[0]["timestamp_ns"] <= start_ns <= time.monotonic_ns(),
                            "invalid start clock")
                    due = start_ns + GAP_NS
        elif transfer.committed is not None and due <= time.monotonic_ns() < deadline:
            # Never earn credit during a slow send, a scheduler stall or an empty queue.
            due = transfer.send(client) + GAP_NS
    require(time.monotonic_ns() < deadline, "peer timeout")
    return transfer.report(start_ns)
