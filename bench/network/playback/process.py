"""Hold one real encrypted sink per sender and verify every completed file."""

import hashlib
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "throughput"))
from peer import Peer, ProtocolError, payload, require
from run import receive


MIB = 1 << 20
LENGTH = 64 * MIB
DIGEST = "c5e19be61c942bcfb84436bbf6875e89a99033d2f82cd8bc9db23a441355ded8"


class SenderFailed(ProtocolError):
    """The sender exited unsuccessfully at a complete record boundary."""


def verify(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for _ in range(64):
            chunk = stream.read(MIB)
            require(len(chunk) == MIB, "truncated fixture")
            digest.update(chunk)
        require(not stream.read(1), "oversized payload")
    require(digest.hexdigest() == DIGEST, "wrong payload")


def records(sender):
    """Bound every complete record and each wait, even for split writes."""
    data = b""
    deadline = time.monotonic() + 90
    while True:
        block = receive(sender.child, deadline)
        if not block:
            require(not data, "truncated playback record")
            sender.child.wait(timeout=10)
            if sender.child.returncode != 0:
                raise SenderFailed("playback sender failed")
            return
        pending = (data + block).split(b"\n")
        data = pending.pop()
        require(len(data) <= 512, "unterminated playback record")
        for line in pending:
            require(len(line) <= 512 and line.isascii(), "invalid sender record")
            yield line.decode("ascii").split(" ")
            deadline = time.monotonic() + 90


class Sink:
    """A new empty picker replaces a receiver only after 64 MiB of proof."""

    def __init__(self, directory: Path, native, width, listener, magnet):
        self.directory = directory
        self.args = [native, "sink", str(width), listener, magnet]
        self.current = None
        self.ordinal = 0

    def start(self):
        self.ordinal += 1
        self.current = Peer(self.directory / "sink", *self.args)
        self.current.expect("ready", 1)
        self.current.send("go")

    def next(self, ordinal):
        require(self.ordinal + 1 == ordinal and self.current, "sink handoff")
        counters = self.current.expect("received", 4)
        require(int(counters[0]) == LENGTH, "receiver lost bytes")
        self.current.finish()
        self.close()
        path = self.directory / "sink"
        verify(path / "sample.bin")
        (path / "sample.bin").unlink()
        path.rmdir()
        self.start()
        return counters

    def close(self):
        if self.current:
            self.current.__exit__(None, None, None)
            self.current = None


def trial(directory: Path, width: int, mode: str, rounds: int):
    """Keep the last partial receiver alive until the pause is physically observed."""
    require(width in (16384, MIB, 4 * MIB) and mode in ("off", "seed"), "workload")
    native = os.environ["ITO_LT_SEED"]
    managed = os.environ["ITO_LT_BENCH"]
    with Peer(directory / "source", native, "source", str(width), "uncapped") as seed:
        port, magnet = seed.expect("source", 2)
        with Peer(directory / "sender", managed, str(width), port, magnet, mode, str(rounds)) as sender:
            [listener] = sender.expect("listen", 1)
            require(0 < int(listener) <= 65535 and listener != port, "listener")
            sink = Sink(directory, native, width, listener, magnet)
            try:
                if mode == "seed":
                    sink.start()
                sender.send("go")
                for fields in records(sender):
                    if fields[0] == "verified":
                        seed.send("finish")
                        require(list(map(int, seed.expect("sent", 4))) == [LENGTH, 0, 0, 0],
                                "source counts")
                        seed.finish()
                        verify(directory / "source/sample.bin")
                        verify(payload(directory / "sender"))
                        sender.send("go")
                    elif fields[0] == "replace":
                        require(mode == "seed" and len(fields) == 2, "invalid sink handoff")
                        yield ["receiver", *sink.next(int(fields[1]))]
                        sender.send("go")
                    else:
                        yield fields
            finally:
                sink.close()
