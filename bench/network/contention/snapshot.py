"""Negotiate once before the zero sample. Never resend a failed observation."""

from bench.network.throughput.channel import COUNTERS, counters
from bench.network.throughput.fixtures import check


def negotiate(peer):
    """Historical binaries announce the port and peer count without a version."""
    fields = peer.expect("ready")
    check(len(fields) == 2 or len(fields) == 3 and fields[2] == "2")
    port, count = counters(fields[:2], 2)
    check(0 < port <= 65535 and count == 1)
    if len(fields) == 2:
        return str(port), 1, peer
    return str(port), 2, Snapshot(peer)


class Snapshot:
    """One pipe round trip per Timeline.capture, including the initial observation.

    The timeline consumes sample and stats in order. Only the latter portion
    of the current reply lives across its resource checkpoint.
    """

    def __init__(self, peer):
        self.peer = peer
        self.child = peer.child
        self.pending = None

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
