"""Compare one-pass encrypted uploads without rewriting the receiver on each pass."""

from contextlib import ExitStack, contextmanager
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from check import FIXTURE, LENGTH, MIB, managed_payload, timings, verify_source
from peer import Peer, ProtocolError, require

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.baseline import rusage
from bench.network.throughput import residency


@contextmanager
def sender(root, mode):
    """Keep a single already-verified sender blocked on its pipe between passes."""
    root.mkdir()
    native = Path(os.environ["ITO_LT_SEED"]).resolve(strict=True)
    managed = mode == "managed"
    command = [os.environ["ITO_LT_BENCH"]] if managed else [native, "bare"]
    with Peer(root / "source", native, "source", str(MIB), "uncapped") as source:
        port, magnet = source.expect("source", 2)
        launched = time.monotonic_ns()
        with Peer(root / "candidate", *command, str(MIB), port, magnet) as peer:
            [listener] = peer.expect("ready", 1)
            require(listener != port, "unexpected seed listener")
            peer.send("go")
            timings("download", peer.expect("received", 5 if managed else 4)[:4])
            source.send("finish")
            verify_source(source.expect("sent", 4), "uncapped")
            source.finish()
            path = managed_payload(root) if managed else root / "candidate/sample.bin"
            require(path.stat().st_size == LENGTH, "wrong payload size")
            if managed:
                peer.send("seed")
                peer.expect("sharing")
                peer.send("passes")
                peer.expect("waiting")
            trial = Sender(peer, mode, path, launched, [native, "memory", str(MIB), listener, magnet])
            yield trial
            peer.send("finish")
            [sent] = peer.expect("sent", 1)
            require(int(sent) == trial.passes * LENGTH, "incorrect total uploaded")
            peer.finish()
            with path.open("rb") as data:
                digest = hashlib.sha256()
                for chunk in iter(lambda: data.read(MIB), b""):
                    digest.update(chunk)
                require(digest.hexdigest() == FIXTURE, "wrong seed data")


def arrivals(raw):
    blocks, elapsed, changes, between, median, tail, longest, *windows = map(int, raw)
    require(blocks == LENGTH // 16384 and LENGTH // MIB - 1 <= changes < blocks
            and elapsed > 0 and len(windows) == 8 and sum(windows) == elapsed
            and 0 <= between <= elapsed and 0 <= median <= tail <= longest <= elapsed,
            "invalid receiver intervals")
    return dict(windows_ns=windows, arrival_ns=elapsed, changes=changes, between_ns=between,
                gap_p50_ns=median, gap_p95_ns=tail, gap_max_ns=longest)


class Sender:
    def __init__(self, peer, mode, path, launched, sink):
        self.launched = launched
        self.peer = peer
        self.mode = mode
        self.path = path
        self.sink = sink
        self.passes = 0

    def report(self):
        expected = (self.passes + 1) * LENGTH
        if self.mode == "bare":
            self.peer.send("sent")
            [sent] = self.peer.expect("sent", 1)
            require(int(sent) == expected, "wrong bare counter")
            return {}
        sent, turns, jobs, wait, hits, misses, read = map(int, self.peer.expect("pass", 7))
        # A verified slice may skip the worker. Every miss still requires a job.
        # Only the preceding pass's last piece can survive into the next.
        minimum = LENGTH // MIB - int(self.passes > 0)
        require(sent == expected and turns and jobs >= misses >= minimum
                and hits + misses == LENGTH // 16384
                and read == MIB * misses, "inconsistent upload accounting")
        return dict(turns=turns, jobs=jobs, queue_ns=wait, hits=hits, misses=misses,
                    upload_read_bytes=read)

    def sample(self, condition):
        cache = residency.prepare(self.path, condition)
        pid = self.peer.child.pid
        with tempfile.TemporaryDirectory(prefix="ito-receiver-") as directory, Peer(
                Path(directory) / "sink", *self.sink) as sink:
            sink.expect("ready", 1)
            cache["confirmed_pages"] = residency.confirm(self.path, condition, cache)
            start = rusage.sample(pid)
            if self.mode == "managed":
                self.peer.send("serve")
            age = time.monotonic_ns() - self.launched
            sink.send("go")
            received = timings("seed", sink.expect("received", 4))
            end = rusage.sample(pid)
            sink.send("verify")
            arrival = arrivals(sink.expect("arrival", 15))
            require(arrival["arrival_ns"] < (received["seed_us"] + 1) * 1000,
                    "arrival intervals exceed the transfer clock")
            sink.finish()
        work = self.report()
        read = end.read_bytes - start.read_bytes
        require(end.cpu_ns >= start.cpu_ns and read >= 0, "counter regressed")
        # Page residency alone cannot show whether a sender satisfied the
        # transfer from its own buffers. Require independent I/O evidence.
        require(read * 100 >= 99 * LENGTH if condition == "cold" else read * 100 <= LENGTH,
                f"{condition} pass {self.passes + 1} read {read} bytes outside seed cache target")
        self.passes += 1
        return dict(diagnostic_only=True, age_ns=age, mode=self.mode, condition=condition, cache=cache,
                    cpu_ns=end.cpu_ns - start.cpu_ns, disk_read=read,
                    **received, **arrival, **work)


def run(mode):
    if sys.platform != "darwin" or mode not in ("paired", "managed", "bare"):
        raise ValueError("macOS seed diagnostics only")
    order = ("bare", "managed") if mode == "paired" else (mode,)
    with tempfile.TemporaryDirectory(prefix="ito-seeding-") as directory, ExitStack() as stack:
        peers = {name: stack.enter_context(sender(Path(directory) / name, name)) for name in order}
        rows = []
        # Keep pass four: the 256 MiB boundary may exhaust a peer's
        # accumulated quota. Repeat hot after it to expose this effect.
        for trial, condition in enumerate(("hot", "cold", "cold", "hot", "hot"), 1):
            for name in (order if trial % 2 else order[::-1]):
                row = peers[name].sample(condition)
                require(row["mode"] == name and row["condition"] == condition, "mixed seed trial")
                rows.append(dict(trial=trial, **row))
    for row in rows:
        print(json.dumps(row), flush=True)


def main(mode):
    try:
        run(mode)
    except ProtocolError as error:
        sys.exit(f"FAIL: {error}")
    except (KeyError, OSError, ValueError, subprocess.SubprocessError):
        sys.exit("FAIL: seeding process or measurement failed")


if __name__ == "__main__":
    main(sys.argv[1])
