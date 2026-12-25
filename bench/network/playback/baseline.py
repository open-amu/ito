"""Own one source and one playback process for one cache-conditioned interval."""

import os
from pathlib import Path

from bench.network.child import peer
from .evidence import COUNTERS, INTERVALS, READBACK, collect
from .layout import LENGTH, MEDIA, META, source, verify


FIELDS = frozenset((*COUNTERS, *INTERVALS, *READBACK, "tickets_ns", "tails_ns", "first_ns", "stall_ns",
                    "sample_bytes", "wrong_bytes", "stale_wakeups", "starts_ns",
                    "seeks_ns", "seek_ns", "bytes_after_revoke"))


def trial(directory: Path, width: int, protocol: str, mode: str,
          chunk: int = 65536, rounds: int = 1, *, prepare, observe, reap, hot=None):
    """Use observations 0 and 1 for the window and 2 for full-lifetime wait4."""
    if ((width, protocol) not in META or mode not in ("bare", "managed", "chunk", "window")
            or chunk not in (65536, 131072, 262144) or type(rounds) is not int
            or not 1 <= rounds <= (1 if mode in ("chunk", "window") else 1000)):
        raise ValueError("invalid playback scenario")
    length, media, metadata = LENGTH, MEDIA, META[width, protocol]
    prefix = ""
    if hot is not None:
        if protocol != "v1" or mode not in ("bare", "managed") or rounds != 100:
            raise ValueError("invalid hot comparison")
        from .hot_media import PINS, PIECES
        media, metadata = PINS[width]
        length, prefix = PIECES * width, "hot-"
    native = os.environ["ITO_LT_SEED"]
    sender, reader = directory.resolve() / "source", directory.resolve() / "reader"
    with peer(sender, native, prefix + "source", str(width), protocol) as seed:
        if hot is not None:
            hot.start("source", seed.child.pid)
        port, topic = source(seed.read(), protocol)
        verify(sender / "sample.torrent", metadata, 1 << 20)
        verify(sender / "sample.bin", media, length)
        if mode == "bare":
            args = [native, prefix + "bare", str(width), port, topic, str(rounds)]
        else:
            args = [os.environ["ITO_LT_BENCH"], "baseline", str(width), port,
                    topic, prefix + mode, str(chunk), str(rounds)]
        with peer(reader, *args) as client:
            if hot is not None:
                hot.start("candidate", client.child.pid)
            header = client.read()
            if header != "verified" and (mode == "bare" or header != "verified 2"):
                raise ValueError("incomplete download")
            seed.send("finish")
            if seed.read() != f"sent {length}":
                raise ValueError("unexpected seed counts")
            if hot is not None:
                if seed.read() != "closed":
                    raise ValueError("missing seed shutdown barrier")
                hot.close("source")
                seed.send()
            seed.finish(reap, "source")
            paths = [reader / "sample.bin"] if mode == "bare" else list(reader.glob("*/payload-*"))
            if len(paths) != 1:
                raise ValueError("unexpected playback layout")
            verify(paths[0], media, length)
            prepare(paths[0])
            observe(client.child.pid)
            client.send()
            if client.read(60 + max(240, rounds)) != "measured":
                raise ValueError("incomplete playback interval")
            observe(client.child.pid)
            client.send()
            result = collect(client.read, width, protocol, mode, chunk, rounds,
                             legacy=header == "verified")
            observe(client.child.pid)
            if hot is not None:
                hot.close("candidate", length)
            client.send()
            client.finish(reap, "candidate")
            return result
