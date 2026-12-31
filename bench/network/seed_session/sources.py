"""Eight loopback-only BEP 9 sources. The supervisor owns the timeout and start barrier."""

import asyncio
import hashlib
import struct
import time
from collections import OrderedDict
from contextlib import asynccontextmanager
from functools import lru_cache

from .comparison import BLOCK, GAP, LENGTH, TASKS, require

PIECE = 256 << 10
DEPTH = 32
HEADER = b"\x13BitTorrent protocol"


def payload(task, block):
    return struct.pack("<I", task * (LENGTH // BLOCK) + block) * (BLOCK // 4)


@lru_cache(TASKS)
def info(task):
    hashes = bytearray()
    for piece in range(LENGTH // PIECE):
        digest = hashlib.sha1()
        for offset in range(0, PIECE, BLOCK):
            digest.update(payload(task, (piece * PIECE + offset) // BLOCK))
        hashes.extend(digest.digest())
    return (f"d6:lengthi{LENGTH}e4:name1:x12:piece lengthi{PIECE}e6:pieces{len(hashes)}:".encode()
            + hashes + b"e")


def frame(data):
    return struct.pack("!I", len(data)) + data


async def read_frame(reader, allow_eof=False):
    try:
        size, = struct.unpack("!I", await reader.readexactly(4))
    except asyncio.IncompleteReadError as error:
        if allow_eof and not error.partial:
            return None
        raise
    require(size <= BLOCK, "oversized download message")
    return await reader.readexactly(size)


class Peer:
    """Bound outstanding work by negotiated depth and total requests by five full passes."""

    def __init__(self, index):
        self.index = index
        self.ready = asyncio.Event()
        self.pending = OrderedDict()
        self.active = set()
        self.sent = set()
        self.times = []
        self.requests = self.cancels = 0

    def receive(self, data):
        if data[:1] == b"\x04":
            require(len(data) == 5, "bad download have")
            piece, = struct.unpack_from("!I", data, 1)
            require(all((piece, n) in self.sent for n in range(0, PIECE, BLOCK)), "early have")
            return
        if not data or data[0] in (0, 1, 2, 3, 5, 20):
            return
        require(len(data) == 13 and data[0] in (6, 8), "bad download request")
        kind, piece, offset, size = struct.unpack("!BIII", data)
        key = piece, offset
        require(piece < LENGTH // PIECE and offset < PIECE and offset % BLOCK == 0
                and size == BLOCK, "bad download range")
        if kind == 8:
            require(key in self.active, "unmatched download cancellation")
            self.cancels += 1
            self.active.remove(key)
            self.pending.pop(key, None)
            if not self.pending:
                self.ready.clear()
            return
        require(key not in self.active, "duplicate download request")
        require(len(self.pending) < DEPTH and self.requests < 5 * LENGTH // BLOCK,
                "download request budget")
        self.requests += 1
        self.active.add(key)
        self.pending[key] = None
        self.ready.set()

    def reply(self, now):
        require(self.pending and (not self.times or now - self.times[-1] >= GAP),
                "unsolicited or early download reply")
        (piece, offset), _ = self.pending.popitem(last=False)
        if not self.pending:
            self.ready.clear()
        self.sent.add((piece, offset))
        self.times.append(now)
        return frame(struct.pack("!BII", 7, piece, offset)
                     + payload(self.index, (piece * PIECE + offset) // BLOCK))

    async def send(self, writer, group):
        await group.started.wait()
        due = group.start_ns + GAP
        while True:
            await self.ready.wait()
            now = time.monotonic_ns()
            if now < due:
                await asyncio.sleep((due - now) / 1e9)
                continue  # The peer may have cancelled during the wait.
            writer.write(self.reply(now))
            await writer.drain()
            due = time.monotonic_ns() + GAP

    def report(self, start_ns):
        require(not self.pending and len(self.sent) == LENGTH // BLOCK, "incomplete download")
        minimum = min(b - a for a, b in zip(self.times, self.times[1:]))
        require(self.times[0] - start_ns >= GAP and minimum >= GAP, "download burst")
        return dict(index=self.index, payload_bytes=len(self.times) * BLOCK,
                    cancels=self.cancels, repeats=self.requests - len(self.sent),
                    first_ns=self.times[0], last_ns=self.times[-1], min_gap_ns=minimum)


class Sources:
    def __init__(self):
        self.peers = [Peer(i) for i in range(TASKS)]
        self.topics = {hashlib.sha1(info(p.index)).digest(): p for p in self.peers}
        self.workers = []
        self.started = asyncio.Event()

    async def handshake(self, reader, write):
        hello = await reader.readexactly(68)
        require(hello[:20] == HEADER and hello[25] & 16, "missing metadata extension")
        topic = hello[28:48]
        peer = self.topics.pop(topic, None)
        require(peer is not None, "wrong or repeated topic")
        metadata = info(peer.index)
        size = len(metadata)
        write(HEADER + bytes(5) + b"\x10\0\0" + topic + b"-ITEST0-abcdefghijkl")
        write(frame(b"\x05" + b"\xff" * (LENGTH // PIECE // 8)))
        write(frame(f"\x14\0d1:md11:ut_metadatai1ee13:metadata_sizei{size}e4:reqqi{DEPTH}ee".encode()))
        extensions = await read_frame(reader)
        require(extensions.startswith(b"\x14\0") and b"11:ut_metadatai2e" in extensions,
                "unexpected metadata handshake")
        require(await read_frame(reader) == b"\x14\x01d8:msg_typei0e5:piecei0ee",
                "unexpected metadata request")
        write(frame(f"\x14\x02d8:msg_typei1e5:piecei0e10:total_sizei{size}ee".encode() + metadata))
        write(frame(b"\x01"))
        return peer

    async def run(self, reader, writer):
        try:
            peer = await self.handshake(reader, writer.write)
            async with asyncio.TaskGroup() as tasks:
                sender = tasks.create_task(peer.send(writer, self))
                while (message := await read_frame(reader, allow_eof=True)) is not None:
                    peer.receive(message)
                sender.cancel()
            require(self.started.is_set(), "download closed before start")
            peer.report(self.start_ns)
        finally:
            writer.close()
            await writer.wait_closed()

    async def ready(self):
        while missing := next((p for p in self.peers if not p.pending), None):
            await missing.ready.wait()

    def start(self):
        require(not self.started.is_set() and all(p.pending for p in self.peers),
                "download start without eight waiting peers")
        self.start_ns = time.monotonic_ns()
        self.started.set()
        return self.start_ns

    async def finish(self):
        require(len(self.workers) == TASKS and self.started.is_set(), "incomplete source group")
        await asyncio.gather(*self.workers)
        return [peer.report(self.start_ns) for peer in self.peers]


@asynccontextmanager
async def serve():
    """The group retains one task per socket through clean EOF or cancels all on exit."""
    group = Sources()
    async with asyncio.TaskGroup() as tasks:
        def accept(reader, writer):
            if len(group.workers) == TASKS:
                writer.close()
                return
            group.workers.append(tasks.create_task(group.run(reader, writer)))

        async with await asyncio.start_server(accept, "127.0.0.1", 0, limit=2 * BLOCK) as server:
            group.port = server.sockets[0].getsockname()[1]
            try:
                yield group
            finally:
                for task in group.workers:
                    task.cancel()
