"""One bounded reply per command. Leave successful exits to the wait4 owner."""

from contextlib import contextmanager
import os
import re
import selectors
import subprocess
import time

from .fixtures import check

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
        with selectors.DefaultSelector() as selector:
            selector.register(self.child.stdout, selectors.EVENT_READ)
            while not line.endswith(b"\n"):
                left = self.deadline - time.monotonic()
                if left <= 0:
                    raise TimeoutError("peer deadline")
                wait = left if cadence is None else min(left, cadence())
                if not selector.select(wait):
                    continue
                part = os.read(self.child.stdout.fileno(), 4096)
                check(part and len(line) + len(part) <= 4096)
                line.extend(part)
        check(line.count(b"\n") == 1 and line.isascii())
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
