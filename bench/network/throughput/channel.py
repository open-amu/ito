"""One bounded reply per command. Leave successful exits to the caller."""

from contextlib import contextmanager
import os
from pathlib import Path
import re
import subprocess
import sys
import time

from .fixtures import check

PROBE = Path(__file__).resolve().parents[3] / "native" / "ito-lt-sys" / "probe"
sys.path.insert(0, str(PROBE))
import supervisor

COUNTERS = ("queued", "queue_peak", "jobs", "queue_ns", "throttles", "throttled_ns",
            "upload_hits", "upload_misses", "write_bytes", "read_bytes", "disk_upload_bytes",
            "interval_ns", "peak_interval_ns", "service_ns", "peak_service_ns")


def counters(raw, count):
    check(len(raw) == count)
    check(all(re.fullmatch("0|[1-9][0-9]{0,19}", number) for number in raw))
    values = [int(number) for number in raw]
    check(all(number < 1 << 64 for number in values))
    return values


class Channel:
    def __init__(self, child, seconds):
        self.child = child
        self.deadline = time.monotonic() + seconds + 60

    def send(self, command):
        self.child.stdin.write((command + "\n").encode("ascii"))
        self.child.stdin.flush()

    def expect(self, label, cadence=None):
        line = bytearray()
        while b"\n" not in line:
            if time.monotonic() >= self.deadline:
                raise TimeoutError("peer deadline")
            deadline = self.deadline
            if cadence is not None:
                # Sampling can itself block. Keep the original peer deadline.
                delay = cadence()
                deadline = min(deadline, time.monotonic() + delay)
            if not supervisor.ready(self.child.stdout, deadline):
                continue
            part = os.read(self.child.stdout.fileno(), 4096)
            check(part and len(line) + len(part) <= 4096)
            line.extend(part)
        if os.name == "nt" and line.endswith(b"\r\n"):
            del line[-2]
        check(line.find(b"\n") == len(line) - 1 and line.isascii())
        tag, *fields = line[:-1].decode("ascii").split(" ")
        check(tag == label)
        return fields

    def source(self):
        port, topic = self.expect("source")
        check(0 < counters([port], 1)[0] <= 65535)
        check(re.fullmatch(r"magnet:\?xt=urn:btih:[a-f0-9]{40}", topic))
        return port, topic

    def ready(self, peers, cadence=None):
        port, count = counters(self.expect("ready", cadence), 2)
        check(port <= 65535 and count == peers)
        return str(port)

    def sample(self, complete=False):
        self.send("complete" if complete else "sample")
        return counters(self.expect("sample"), 4)

    def stats(self):
        self.send("stats")
        fields = counters(self.expect("stats"), len(COUNTERS) + 65)
        return dict(zip(COUNTERS, fields), batches=fields[len(COUNTERS):])


class Snapshot:
    """One pipe round trip per Timeline.capture, including the initial observation.

    The timeline consumes sample and stats in order. Only the latter portion
    of the current reply lives across its resource checkpoint.
    """

    def __init__(self, peer):
        self.peer = peer
        self.child = peer.child
        self.pending = None

    def send(self, command):
        check(self.pending is None and command in ("go", "hold"))
        self.peer.send(command)

    def sample(self):
        check(self.pending is None)
        self.peer.send("snapshot")
        end = 4 + len(COUNTERS)
        values = counters(self.peer.expect("snapshot"), end + 65)
        check(values[2] == 0)
        self.pending = dict(zip(COUNTERS, values[4:end]), batches=values[end:])
        return values[:4]

    def stats(self):
        check(self.pending is not None)
        current, self.pending = self.pending, None
        return current


@contextmanager
def participant(directory, command, role, seconds, checkpoint, reap):
    """The caller owns normal reaping. A pipe or assertion failure kills the child."""
    directory.mkdir(mode=0o700)
    child = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, cwd=directory,
                             env=dict(os.environ, TMPDIR=str(directory.parent.resolve())))
    try:
        if role == "candidate":
            checkpoint(child.pid, -1)
        peer = Channel(child, seconds)
        yield peer
        peer.send("retire")
        check(not peer.expect("retired"))
        if role == "candidate":
            checkpoint(child.pid, -2)
        peer.send("exit")
        reap(child, role)
        check(child.returncode == 0)
    finally:
        if child.returncode is None:
            child.kill()
            child.wait(timeout=10)
        child.stdin.close()
        child.stdout.close()
