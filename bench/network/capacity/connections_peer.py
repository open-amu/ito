"""Drive distinct non-FAST sources on the isolated tracker's loopback address.

The supervisor owns the listeners and checks isolation. One event loop owns
all accepted streams and their bounded queues until the host acknowledges
the result. A disconnect, a deadline or a failed assertion aborts the group.
"""

import select
import socket
import struct
import time
from collections import OrderedDict
from contextlib import ExitStack, contextmanager
from urllib.parse import unquote_to_bytes

import paced
from check import require

LENGTH, PIECE, BLOCK = 128 << 20, 256 << 10, paced.BLOCK
BLOCKS, PIECES = LENGTH // BLOCK, LENGTH // PIECE
RATES = (768 << 10, 256 << 10)
WINDOW = 250_000_000
# The pinned max_out_request_queue and the playback probe's replay budget.
PENDING = 500
MAX_REQUESTS = BLOCKS * (1 + paced.MAX_CANCELS)


def _ports(seeds):
    require(len(seeds) in (16, 32, 64, 100), "invalid source count")
    ports = [seed.getsockname() for seed in seeds]
    require(len(set(ports)) == len(seeds) and all(
        host == "11.0.0.1" and 1024 <= port <= 65535 for host, port in ports), "invalid source addresses")
    return b"".join(struct.pack("!4BH", 11, 0, 0, 1, port) for _, port in ports)


def announce(tracker, seeds, topic):
    """Answer one started announce with exactly the ports used by supply."""
    peers = _ports(seeds)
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
        require(line.startswith(prefix) and line.count(b"&peer_id=") == 1
                and b"&numwant=128&compact=1&no_peer_id=1&event=started " in line, "invalid request")
        require(unquote_to_bytes(line[len(prefix):].split(b"&", 1)[0]) == topic, "wrong topic")
        peer = unquote_to_bytes(line.split(b"&peer_id=")[1].split(b"&", 1)[0])
        require(len(peer) == 20, "invalid announced identity")
        body = f"d8:intervali60e5:peers{len(peers)}:".encode() + peers + b"e"
        client.sendall(f"HTTP/1.1 200 OK\r\nContent-Length: {len(body)}\r\nConnection: close\r\n\r\n".encode()
                       + body)
        return peer


class _Source:
    """One committed block can outlive cancellation. A queued one cannot.

    Retain coordinates only. The same block may be requested on two sockets
    in endgame, or on the same one again after a matching cancellation.
    """

    def __init__(self, client, index):
        client.settimeout(15)
        client.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.client, self.index = client, index
        self.rate = RATES[index % 2]
        self.gap = (BLOCK * 10**9 + self.rate - 1) // self.rate
        self.buffer, self.header = bytearray(), bytearray()
        self.haves, self.active = set(), set()
        self.committed = None
        self.cancelled = False
        self.pending = OrderedDict()
        self.requests = self.cancels = self.late = self.sent = 0
        self.late_replies = self.cancels_after_send = 0
        self.last = self.minimum = self.due = None

    def read(self, topic, peer, group):
        data = self.client.recv(4096)
        if len(self.header) < 68:
            require(data, "closed during handshake")
            left = 68 - len(self.header)
            self.header.extend(data[:left])
            if len(self.header) < 68:
                return
            require(self.header[:20] == b"\x13BitTorrent protocol" and self.header[28:] == topic + peer,
                    "unexpected handshake")
            identity = f"-ITEST0-{self.index:012d}".encode()
            self.client.sendall(self.header[:20] + bytes(8) + topic + identity)
            self.client.sendall(struct.pack("!IB", 1 + PIECES // 8, 5) + b"\xff" * (PIECES // 8)
                                + struct.pack("!IB", 1, 1))
            data = data[left:]
            if not data:
                return
        for message in paced._messages(self.buffer, data):
            self.receive(group, *message)

    def receive(self, group, kind, index, begin=None, size=None):
        require(index < PIECES, "invalid piece")
        if kind == 4:
            require(index not in self.haves and group.coverage[index] == PIECE, "early or repeated have")
            self.haves.add(index)
            group.verified = time.monotonic_ns()
            group.remaining_haves -= 1
            return
        require(begin < PIECE and begin % BLOCK == 0 and size == BLOCK, "invalid block")
        offset = index * PIECE + begin
        if kind == 8:
            require(offset in self.active, "unmatched cancel")
            self.active.remove(offset)
            self.cancels += 1
            if offset in self.pending:
                del self.pending[offset]
            else:
                self.late += 1
                if self.committed is not None and self.committed[0] == offset:
                    require(not self.cancelled, "already cancelled")
                    self.cancelled = True
                else:
                    self.cancels_after_send += 1
            return
        require(index not in self.haves and offset not in self.active, "repeated or verified request")
        require(len(self.pending) + (self.committed is not None) < PENDING
                and group.requests < MAX_REQUESTS, "request budget")
        self.requests += 1
        group.requests += 1
        # Another sender may win during the queue wait. Record what had
        # already crossed the sender boundary when we read this request.
        after_reply = offset in group.covered
        group.requests_after_reply += int(after_reply)
        self.active.add(offset)
        if self.committed is None:
            self.committed = (offset, after_reply)
        else:
            self.pending[offset] = after_reply

    def send(self, group):
        offset, after_reply = self.committed
        index, begin = divmod(offset, PIECE)
        self.client.sendall(struct.pack("!IBII", 9 + BLOCK, 7, index, begin) + paced._block(offset))
        now = time.monotonic_ns()
        require(now >= self.due, "payload burst")
        if self.last is not None:
            gap = now - self.last
            self.minimum = gap if self.minimum is None else min(self.minimum, gap)
        self.sent += 1
        self.late_replies += int(self.cancelled)
        self.last, self.due = now, now + self.gap
        self.committed = self.pending.popitem(last=False) if self.pending else None
        group.copies[offset // BLOCK] += 1
        if offset not in group.covered:
            group.covered.add(offset)
            group.coverage[index] += BLOCK
        else:
            # Progress counts unique blocks supplied on the wire. The final
            # HAVE from every connection is a distinct, later boundary.
            group.duplicate_after_cancel += int(self.cancelled)
            group.duplicates_requested_after_reply += int(after_reply)
            progress = len(group.covered) * 100
            bucket = (int(progress >= BLOCKS * 90) + int(progress >= BLOCKS * 99)
                      + int(progress == BLOCKS * 100) + int(group.remaining_haves == 0))
            group.duplicate_by_progress[bucket] += 1
        self.cancelled = False
        bucket = (now - group.start) // WINDOW
        group.windows.setdefault(bucket, set()).add(self.index)


class _Group:
    def __init__(self, senders):
        self.start = self.verified = None
        self.covered, self.coverage = set(), [0] * PIECES
        self.remaining_haves = senders * PIECES
        self.copies, self.duplicate_by_progress = [0] * BLOCKS, [0] * 5
        self.requests_after_reply = self.duplicate_after_cancel = 0
        self.duplicates_requested_after_reply = 0
        self.requests = 0
        self.windows = {}

    def report(self, sources):
        require(len(self.covered) == BLOCKS and not self.remaining_haves and min(self.copies) >= 1,
                "incomplete coverage")
        # The last HAVE measures verification. Already committed copies may
        # still cross the wire later and must remain in the sender series.
        last = max((self.verified - self.start) // WINDOW, max(self.windows))
        counts = [len(self.windows.get(i, ())) for i in range(last + 1)]
        senders = sum(s.sent > 0 for s in sources)
        require(senders == len(sources) and max(counts) == senders, "insufficient concurrent senders")
        for s in sources:
            require(s.requests == s.sent + s.cancels - s.late, "missing reply")
            require(s.late == s.late_replies + s.cancels_after_send, "missing cancellation")
            require(s.minimum is None or s.minimum >= s.gap, "unpaced reply")
        sent = sum(s.sent for s in sources)
        require(sum(self.copies) == sent and sum(self.duplicate_by_progress) == sent - BLOCKS,
                "unaccounted duplicate payload")
        require(sum(s.requests for s in sources) == self.requests, "missing request")
        return dict(start_ns=self.start, have_ns=self.verified - self.start, payload_bytes=sent * BLOCK,
                    last_send_ns=max(s.last for s in sources) - self.start,
                    duplicate_sends=sent - BLOCKS, duplicate_blocks=sum(c > 1 for c in self.copies),
                    max_copies=max(self.copies), duplicate_after_cancel=self.duplicate_after_cancel,
                    duplicate_by_progress=self.duplicate_by_progress, requests_after_reply=self.requests_after_reply,
                    duplicates_requested_after_reply=self.duplicates_requested_after_reply,
                    cancelled_queued=sum(s.cancels - s.late for s in sources),
                    late_replies=sum(s.late_replies for s in sources),
                    cancels_after_send=sum(s.cancels_after_send for s in sources),
                    senders=senders, peak_senders=max(counts), senders_per_250ms=counts,
                    request_count=self.requests, repeat_requests=self.requests - BLOCKS, send_count=sent,
                    cancel_count=sum(s.cancels for s in sources), late_cancels=sum(s.late for s in sources),
                    sources=[dict(index=s.index, rate=s.rate, sends=s.sent, requests=s.requests,
                                  cancels=s.cancels, late=s.late, late_replies=s.late_replies,
                                  cancels_after_send=s.cancels_after_send, min_gap_ns=s.minimum) for s in sources])


@contextmanager
def supply(seeds, topic, peer, start):
    """Open the gate once all sockets request data. Hold them across the yield."""
    _ports(seeds)
    sources, listeners = {}, {seed: i for i, seed in enumerate(seeds)}
    group = _Group(len(seeds))
    deadline = time.monotonic_ns() + 45_000_000_000
    with ExitStack() as stack:
        while True:
            now = time.monotonic_ns()
            require(now < deadline, "peer timeout")
            wake = deadline
            if group.start is not None:
                if all(len(s.haves) == PIECES and s.committed is None and not s.buffer for s in sources.values()):
                    break
                wake = min((s.due for s in sources.values() if s.committed is not None), default=deadline)
            wait = max(0, min(wake, deadline) - now) / 1e9
            for sock in select.select([*listeners, *sources], [], [], wait)[0]:
                if sock in sources:
                    sources[sock].read(topic, peer, group)
                else:
                    client, _ = sock.accept()
                    stack.enter_context(client)
                    index = listeners[sock]
                    require(index is not None, "repeated connection")
                    listeners[sock] = None
                    sources[client] = _Source(client, index)
            if group.start is None:
                if len(sources) == len(seeds) and all(s.committed is not None for s in sources.values()):
                    ready = time.monotonic_ns()
                    require(ready < deadline, "peer timeout")
                    group.start = start()
                    require(ready <= group.start <= time.monotonic_ns(), "invalid start clock")
                    for source in sources.values():
                        source.due = group.start + source.gap
                continue
            for source in sources.values():
                if source.committed is not None and source.due <= time.monotonic_ns() < deadline:
                    source.send(group)
        yield group.report(sorted(sources.values(), key=lambda s: s.index))
