"""Sample one stable sender and its cold SQLite profile every five minutes."""

from contextlib import ExitStack
import os
from pathlib import Path
from statistics import median
import tempfile
import time

from bench.baseline import rusage
from bench.network.capacity.resources import open_handles, sample
from bench.network.throughput.channel import counters, participant
from bench.network.throughput.fixtures import MIB, check, prepare_fixture

LENGTH = 64 * MIB
INTERVAL = 300
INTERVAL_NS = INTERVAL * 10**9
TWO_HOURS = 7200 // INTERVAL
FIELDS = frozenset({"records", "active", "cold", "samples", "hours", "diagnostic", "smoke",
                    "restart_ns", "recheck_ns", "recheck_bytes", "idle_ns", "idle_cpu_ns",
                    "elapsed_ns", "uploaded_bytes", "handles", "threads", "sockets", "rss_kib",
                    "cycle_ns", "stable", "initial_rss_kib", "final_rss_kib", "handles_before",
                    "handles_after", "baseline_handles", "balanced", "memory_within_limit"})


def assess(rows, baseline, hours, smoke):
    """Short runs never assert compliance with the two disjoint two-hour windows."""
    check(hours in (2, 24, 72) and len(rows) == (2 if smoke else hours * 3600 // INTERVAL))
    check(baseline > 0)
    previous = 0
    for index, row in enumerate(rows, 1):
        check(row["uploaded_bytes"] == index * LENGTH and row["elapsed_ns"] > previous)
        check(row["idle_cpu_ns"] >= 0 and row["idle_ns"] > 0)
        if not smoke:
            check(index * INTERVAL_NS <= row["elapsed_ns"] < (index + 1) * INTERVAL_NS)
        previous = row["elapsed_ns"]
    balanced = all(row["handles_before"] == row["handles_after"] == row["handles"] == baseline
                   for row in rows)
    if smoke or hours == 2:
        return dict(diagnostic=True, balanced=balanced)
    initial = median(row["rss_kib"] for row in rows[:TWO_HOURS])
    final = median(row["rss_kib"] for row in rows[-TWO_HOURS:])
    within = final * 100 <= initial * 105
    return dict(diagnostic=False, balanced=balanced, memory_within_limit=within,
                initial_rss_kib=initial, final_rss_kib=final, stable=within and balanced)


def idle(peer):
    peer.send("idle")
    check(not peer.expect("idle"))


def cycle(peer):
    before = open_handles(peer.child.pid)
    begin = time.monotonic_ns()
    peer.send("cycle")
    check(not peer.expect("released"))
    elapsed = time.monotonic_ns() - begin
    return dict(handles_before=before, handles_after=open_handles(peer.child.pid), cycle_ns=elapsed)


def reap(child, role):
    rusage.wait(child)


def receive(native, peer, listener, topic, path):
    command = [native, "window", "meter", str(MIB), str(LENGTH), topic, "60", listener]
    with participant(path, command, "receiver", 60, None, reap) as meter:
        meter.ready(1)
        peer.send("send")
        meter.send("go")
        check(meter.sample(complete=True)[0] == LENGTH)
        uploaded, = counters(peer.expect("uploaded"), 1)
    idle(peer)
    return uploaded


def observe(native, peer, listener, topic, root, hours, smoke):
    pid = peer.child.pid
    idle(peer)
    cycle(peer)  # Start the two-hour windows after first-use allocations.
    baseline = open_handles(pid)
    start = time.monotonic_ns()
    rows = []
    for index in range(1, (2 if smoke else hours * 3600 // INTERVAL) + 1):
        last_cpu = rusage.sample(pid).cpu_ns
        before = time.monotonic_ns()
        if not smoke:
            deadline = start + index * INTERVAL_NS
            check(before < deadline)
            time.sleep((deadline - before) / 10**9)
        now = time.monotonic_ns()
        idle_cpu = rusage.sample(pid).cpu_ns - last_cpu
        row = cycle(peer)
        uploaded = receive(native, peer, listener, topic, root / f"receiver{index}")
        row.update(sample(pid)._asdict(), elapsed_ns=now - start, handles=open_handles(pid),
                   uploaded_bytes=uploaded, idle_ns=now - before, idle_cpu_ns=idle_cpu)
        rows.append(row)
    return dict(samples=rows, baseline_handles=baseline, **assess(rows, baseline, hours, smoke))


def execute(binary: Path, records: int, hours: int, *, smoke: bool = False) -> dict:
    """One bounded profile. Cancellation kills all children and deletes only this temporary root."""
    check(records in (100, 1000) and hours in (2, 24, 72))
    native = Path(os.environ["ITO_LT_SEED"]).resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=Path.cwd()) as directory, ExitStack() as sources:
        root = Path(directory)
        torrent, _ = prepare_fixture(native, root / "fixtures", MIB, LENGTH)
        command = [native, "window", "source", str(MIB), str(LENGTH), torrent, "660"]
        source = sources.enter_context(participant(root / "source", command, "source",
                                                   1800, None, reap))
        port, topic = source.source()
        candidate = [binary.resolve(strict=True), str(records), port, topic]
        with participant(root / "seeding", candidate, "candidate", 1800,
                         lambda *_: None, reap) as peer:
            listener, restart, recheck, size = counters(peer.expect("ready"), 4)
            check(0 < listener <= 65535 and restart >= recheck > 0 and size == LENGTH)
            sources.close()
            peer.deadline = time.monotonic() + (0 if smoke else hours * 3600) + 300
            result = observe(native, peer, str(listener), topic, root, hours, smoke)
    return dict(records=records, active=1, cold=records - 1, smoke=smoke, hours=hours,
                restart_ns=restart, recheck_ns=recheck, recheck_bytes=size, **result)
