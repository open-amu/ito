"""Negotiate once before the zero sample. Never resend a failed observation."""

from bench.network.throughput.channel import Snapshot, counters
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
