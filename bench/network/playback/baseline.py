"""Own one source and one playback process for one cache-conditioned interval."""

from contextlib import contextmanager
import os
from pathlib import Path
import selectors
import subprocess
import time

from .evidence import COUNTERS, collect
from .layout import LENGTH, MEDIA, META, source, verify


FIELDS = frozenset((*COUNTERS, "tickets_ns", "tails_ns", "first_ns", "stall_ns",
                    "sample_bytes", "wrong_bytes", "stale_wakeups", "starts_ns",
                    "seeks_ns", "seek_ns", "bytes_after_revoke"))


class Pipe:
    """Limit every partial or complete observation, including a stalled sender."""

    def __init__(self, child):
        self.child = child
        self.pending = b""

    def send(self, command="go"):
        self.child.stdin.write(command.encode("ascii") + b"\n")
        self.child.stdin.flush()

    def read(self, seconds=75):
        deadline = time.monotonic() + seconds
        with selectors.DefaultSelector() as selector:
            selector.register(self.child.stdout, selectors.EVENT_READ)
            while b"\n" not in self.pending:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not selector.select(remaining):
                    raise TimeoutError("playback observer stalled")
                data = os.read(self.child.stdout.fileno(), 4096)
                if not data or len(self.pending) > 512:
                    raise ValueError("truncated playback evidence")
                self.pending += data
        line, self.pending = self.pending.split(b"\n", 1)
        if not line.isascii() or len(line) > 512:
            raise ValueError("invalid playback reply")
        return line.decode("ascii")

    def finish(self, reap, role):
        reap(self.child, role)
        if self.child.returncode != 0 or self.pending or self.child.stdout.read(1):
            raise ValueError("unexpected playback exit")


@contextmanager
def peer(root, *command):
    root.mkdir(mode=0o700)
    env = dict(os.environ, TMPDIR=str(root.parent))
    with subprocess.Popen(command, cwd=root, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, env=env) as child:
        try:
            yield Pipe(child)
        finally:
            # Successful reapers set returncode after wait4. A timeout or
            # malformed observation must never strand a writer or listener.
            if child.poll() is None:
                child.kill()
                child.wait(timeout=10)


def trial(directory: Path, width: int, protocol: str, mode: str,
          chunk: int = 65536, rounds: int = 1, *, prepare, observe, reap):
    """Use observations 0 and 1 for the window and 2 for full-lifetime wait4."""
    if ((width, protocol) not in META or mode not in ("bare", "managed", "chunk", "window")
            or chunk not in (65536, 131072, 262144) or type(rounds) is not int
            or not 1 <= rounds <= (1 if mode in ("chunk", "window") else 1000)):
        raise ValueError("invalid playback scenario")
    native = os.environ["ITO_LT_SEED"]
    sender, reader = directory.resolve() / "source", directory.resolve() / "reader"
    with peer(sender, native, "source", str(width), protocol) as seed:
        port, topic = source(seed.read(), protocol)
        verify(sender / "sample.torrent", META[width, protocol], 1 << 20)
        verify(sender / "sample.bin", MEDIA)
        if mode == "bare":
            args = [native, "bare", str(width), port, topic, str(rounds)]
        else:
            args = [os.environ["ITO_LT_BENCH"], "baseline", str(width), port,
                    topic, mode, str(chunk), str(rounds)]
        with peer(reader, *args) as client:
            if client.read() != "verified":
                raise ValueError("incomplete download")
            seed.send("finish")
            if seed.read() != f"sent {LENGTH}":
                raise ValueError("unexpected seed counts")
            seed.finish(reap, "source")
            paths = [reader / "sample.bin"] if mode == "bare" else list(reader.glob("*/payload-*"))
            if len(paths) != 1:
                raise ValueError("unexpected playback layout")
            verify(paths[0], MEDIA)
            prepare(paths[0])
            observe(client.child.pid)
            client.send()
            if client.read(60 + max(240, rounds)) != "measured":
                raise ValueError("incomplete playback interval")
            observe(client.child.pid)
            client.send()
            result = collect(client.read, width, protocol, mode, chunk, rounds)
            observe(client.child.pid)
            client.send()
            client.finish(reap, "candidate")
            return result
