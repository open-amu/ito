"""A ticket is a single authorization, even when consumed in several borrows."""

import re

from .layout import LENGTH, MIB


COUNTERS = (
    "elapsed_ns", "release_ns", "read_requests", "read_bytes", "v1_hashes",
    "v2_leaf_hashes", "v2_proof_hashes", "drains", "drain_ns",
)


def record(line, tag, count):
    fields = line.split(" ")
    if (len(fields) != count + 1 or fields[0] != tag
            or not all(re.fullmatch(r"0|[1-9][0-9]{0,18}", field) for field in fields[1:])):
        raise ValueError("invalid playback record")
    return list(map(int, fields[1:]))


def stream_record(line, width):
    """The first four requested pieces are 0, 3, 1 and 2. A cached start
    invalidates a live trial. Prefetch on subsequent reads is evidence.
    """
    received, held = record(line, "stream", 2)
    if (width not in (16384, MIB, 4 * MIB) or not 4 * width <= received <= LENGTH
            or held >= 16 or held & 1):
        raise ValueError("invalid live inventory")
    return received, held


def playback_counts(counts, protocol, width, window, rounds):
    v1, leaves, proofs = (counts[name] for name in COUNTERS[4:7])
    if not counts["release_ns"] or not counts["read_requests"]:
        raise ValueError("missing playback evidence")
    # One disk round trip carries whole blocks of a single piece, at most 1 MiB.
    requests, size = counts["read_requests"], counts["read_bytes"]
    if size % 16384 or not requests * 16384 <= size <= requests * MIB:
        raise ValueError("unexpected playback read size")
    if bool(counts["drains"]) != bool(counts["drain_ns"]):
        raise ValueError("missing drain duration")
    # Validate independently observed counts against the access plan, never
    # manufacture a hashing observation from the requested byte volume.
    if window:
        pieces = LENGTH // min(width, window)
        if counts["drains"] or counts["read_bytes"] != pieces * width:
            raise ValueError("unexpected sequential amplification")
    else:
        pieces = 5 * rounds
        if not 0 < counts["drains"] <= rounds or counts["read_bytes"] < pieces * width:
            raise ValueError("unobserved cancellation")
    if protocol != "v1" and leaves != proofs * (width // 16384):
        raise ValueError("wrong leaf count")
    if (protocol == "v1" and (leaves or proofs)
            or protocol == "v2" and v1
            or protocol == "hybrid" and v1 != proofs):
        raise ValueError("wrong hash family")
    # A cancelled read may have already reached native verification.
    maximum = pieces if window else pieces + rounds - counts["drains"]
    if not pieces <= max(v1, proofs) <= maximum:
        raise ValueError("missing hash evidence")


def collect(read, width, protocol, mode, chunk, rounds):
    """Reject a missing ticket, duplicate cycle, partial borrow or missing cleanup."""
    window = {"chunk": chunk, "window": 8 * MIB}.get(mode)
    size = window or 4096
    count = LENGTH // size if window else 5 * rounds
    tickets, tails, starts, seeks = [], [], [], []
    stall = 0
    for index in range(count):
        pattern, first, tail, wait, length = record(read(), "ticket", 5)
        if (pattern != (5 if window else index % 5) or length != size
                or not 0 < first <= wait <= tail or (size <= chunk and first != tail)):
            raise ValueError("invalid playback ticket")
        tickets.append(first)
        tails.append(tail)
        if pattern == 0:
            starts.append(first)
        if pattern == 1:
            seeks.append(first)
        # Parallel readers share a start time. Count their union once.
        if pattern != 3:
            stall += wait
        else:
            stall += max(0, wait - tickets[-2])
    if mode == "bare":
        [elapsed] = record(read(), "bare", 1)
        result = {"elapsed_ns": elapsed}
    else:
        result = dict(zip(COUNTERS, record(read(), "managed", len(COUNTERS))))
        playback_counts(result, protocol, width, window, rounds)
        result["bytes_after_revoke"] = 0
    if result["elapsed_ns"] < max(stall, max(tails)) or read() != "closed":
        raise ValueError("incomplete playback evidence")
    result.update(tickets_ns=tickets, tails_ns=tails, first_ns=tickets[0], stall_ns=stall,
                  sample_bytes=count * size, wrong_bytes=0, stale_wakeups=0)
    if not window:
        result.update(starts_ns=starts, seeks_ns=seeks, seek_ns=seeks[0])
    return result
