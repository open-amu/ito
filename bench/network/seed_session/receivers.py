"""One plain loopback peer per topic. Check the wire continuously through EOF."""

import asyncio
import hashlib
from pathlib import Path
import socket
import struct
import time

BLOCK = 16_384
HELLO = b"\x13BitTorrent protocol"


def _check(condition, reason):
    if not condition:
        raise ValueError(reason)


def _fixtures(count):
    _check(1 <= count <= 100, "seed count")
    for index in range(count):
        name = f"seed{index}"
        blocks = tuple(bytes([index + tag]) * BLOCK for tag in (1, 101))
        info = (f"d6:lengthi32768e4:name{len(name)}:{name}12:piece lengthi32768e6:pieces20:".encode()
                + hashlib.sha1(b"".join(blocks)).digest() + b"e")
        yield name, blocks, info


def prepare(root: Path, count: int):
    root.mkdir(mode=0o700, exist_ok=True)
    _check(not root.is_symlink() and not any(root.iterdir()), "expected empty seed directory")
    for name, blocks, info in _fixtures(count):
        with (root / name).open("xb") as payload:
            payload.writelines(blocks)
        with (root / f"{name}.torrent").open("xb") as torrent:
            torrent.write(b"d4:info" + info + b"e")


class _Peer(asyncio.Protocol):
    def __init__(self, owner):
        self.owner = owner
        self.buffer = bytearray()
        self.index = self.pending = self.received = None
        self.announced = self.unchoked = self.closed = False

    def connection_made(self, transport):
        self.transport = transport
        if len(self.owner.live) >= len(self.owner.topics):
            self.owner.fail("too many connections")
            transport.abort()
            return
        self.owner.live.add(self)

    def connection_lost(self, exc):
        if exc or self.index is None or self.buffer:
            self.owner.fail("unclean peer close")
        self.closed = True
        self.owner.live.discard(self)
        self.owner.changed.set()

    def data_received(self, data):
        self.buffer.extend(data)
        try:
            if self.index is None:
                if len(self.buffer) < 68:
                    return
                hello = bytes(self.buffer[:68])
                del self.buffer[:68]
                topic = hello[28:48]
                index = self.owner.topics.get(topic)
                _check(hello[:20] == HELLO and index is not None, "unexpected handshake")
                _check(index not in self.owner.peers, "duplicate topic")
                self.index = index
                self.owner.peers[index] = self
                # Decline FAST even when offered. Only a bitfield can announce the piece.
                self.transport.write(HELLO + bytes(8) + topic + f"-ITEST0-{index:012d}".encode())
            while len(self.buffer) >= 4:
                size, = struct.unpack_from("!I", self.buffer)
                _check(size in (0, 1, 2, BLOCK + 9), "unexpected frame length")
                if len(self.buffer) < size + 4:
                    break
                if size:
                    self.message(self.buffer[4:4 + size])
                del self.buffer[:4 + size]
        except ValueError as error:
            self.owner.fail(str(error))
            self.transport.abort()
        self.owner.changed.set()

    def message(self, payload):
        if not self.announced:
            _check(payload == b"\x05\x80", "invalid seed bitfield")
            self.announced = True
            self.transport.write(struct.pack("!IB", 1, 2))  # interested
        elif payload in (b"\x00", b"\x01"):
            self.unchoked = bool(payload[0])
        else:
            _check(self.pending is not None and self.received is None, "unsolicited or repeated reply")
            _check(payload[:9] == struct.pack("!BII", 7, 0, self.pending * BLOCK), "unexpected reply")
            _check(payload[9:] == self.owner.blocks[self.index][self.pending], "wrong block contents")
            self.received = time.monotonic_ns()


class Receivers:
    """The caller owns the experiment deadline and shuts the source down before exit."""

    def __init__(self, root: Path, count: int):
        self.topics, self.blocks = {}, []
        for name, blocks, info in _fixtures(count):
            _check((root / f"{name}.torrent").read_bytes() == b"d4:info" + info + b"e", "unexpected seed")
            self.topics[hashlib.sha1(info).digest()] = len(self.blocks)
            self.blocks.append(blocks)
        _check(len(self.topics) == count, "duplicate seed")
        self.live, self.peers = set(), {}
        self.changed = asyncio.Event()
        self.error = None

    async def __aenter__(self):
        loop = asyncio.get_running_loop()
        self.server = await loop.create_server(lambda: _Peer(self), "127.0.0.1", 0, family=socket.AF_INET)
        self.port = self.server.sockets[0].getsockname()[1]
        return self

    async def __aexit__(self, kind, *_):
        self.server.close()
        try:
            if kind is None:
                await self._wait(lambda: not self.live)
                _check(all(p.pending is None for p in self.peers.values()), "unresolved request")
        finally:
            for peer in tuple(self.live):
                peer.transport.abort()
            await self.server.wait_closed()

    def fail(self, reason):
        self.error = self.error or reason
        self.changed.set()

    async def _wait(self, predicate):
        while self.error is None and not predicate():
            self.changed.clear()
            await self.changed.wait()
        _check(self.error is None, self.error)

    def _group(self, indices, block=0):
        _check(self.error is None, self.error)
        group = tuple(indices)
        _check(group and len(set(group)) == len(group) and block in (0, 1), "invalid request group")
        _check(all(i in range(len(self.blocks)) for i in group), "unknown topic")
        return group

    async def ready(self, indices):
        group = self._group(indices)

        def available():
            _check(not any(self.peers[i].closed for i in group if i in self.peers), "early close")
            return all(i in self.peers and self.peers[i].unchoked for i in group)

        await self._wait(available)

    async def request(self, indices, block=0):
        group = self._group(indices, block)
        await self.ready(group)
        peers = [self.peers[i] for i in group]
        _check(all(p.pending is None and not p.buffer for p in peers), "pending request or partial frame")
        packet = struct.pack("!IBIII", 13, 6, 0, block * BLOCK, BLOCK)
        for peer in peers:
            peer.pending = block
            peer.transport.write(packet)

    async def receive(self, indices, block=0):
        group = self._group(indices, block)
        _check(all(i in self.peers for i in group), "missing peer")
        peers = [self.peers[i] for i in group]

        def complete():
            _check(all(p.pending == block for p in peers), "no matching request")
            _check(not any(p.closed and p.received is None for p in peers), "missing reply")
            return all(p.received is not None for p in peers)

        await self._wait(complete)
        stamps = {p.index: p.received for p in peers}
        for peer in peers:
            peer.pending = peer.received = None
        return stamps

    async def closed(self, index):
        """Removal can settle a rejected request only after EOF with zero piece replies."""
        _check(index in self.peers, "unknown peer")
        peer = self.peers[index]
        await self._wait(lambda: peer.closed)
        _check(self.peers.get(index) is peer, "stale close")
        _check(peer.received is None, "payload sent before removal")
        del self.peers[index]
