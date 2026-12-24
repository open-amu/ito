"""One warmed file per sender, up to eight verified in-memory receivers per wave."""

from contextlib import ExitStack
from pathlib import Path
import tempfile
import time

from check import LENGTH, MIB, timings
from peer import Peer, require
from bench.baseline import rusage
from bench.network.throughput import residency

FANOUT = (1, 2, 4, 8)


def arrivals(raw):
    blocks, elapsed, changes, between, median, tail, longest, *windows = map(int, raw)
    require(blocks == LENGTH // 16384 and LENGTH // MIB - 1 <= changes < blocks
            and elapsed > 0 and len(windows) == 8 and sum(windows) == elapsed
            and 0 <= between <= elapsed and 0 <= median <= tail <= longest <= elapsed,
            "invalid receiver intervals")
    return dict(windows_ns=windows, arrival_ns=elapsed, changes=changes, between_ns=between,
                gap_p50_ns=median, gap_p95_ns=tail, gap_max_ns=longest)


def interval(rows):
    # The first block cannot precede go. The last must precede the
    # received reply. Bound both without aligning process clock origins.
    require(len(rows) in FANOUT and all(0 < row["arrival_ns"] <= row["reply_ns"] - row["go_ns"]
                                        for row in rows), "invalid transfer bounds")
    first = max(row["reply_ns"] - row["arrival_ns"] for row in rows)
    last = min(row["go_ns"] + row["arrival_ns"] for row in rows)
    require(last > first, "inconclusive transfer overlap")
    return last - first


def sample(trial, copies):
    """Reap every receiver on exit. Time payload only and verify all copies before accounting."""
    require(copies in FANOUT, "invalid receiver count")
    cache = residency.prepare(trial.path, "hot")
    pid = trial.peer.child.pid
    with tempfile.TemporaryDirectory(prefix="ito-receivers-") as directory, ExitStack() as stack:
        sinks = [stack.enter_context(Peer(Path(directory) / str(i), *trial.sink)) for i in range(copies)]
        ports = [sink.expect("ready", 1)[0] for sink in sinks]
        require(len(set(ports)) == copies, "duplicate receiver")
        cache["confirmed_pages"] = residency.confirm(trial.path, "hot", cache)
        start = rusage.sample(pid)
        if trial.mode == "managed":
            trial.peer.send("serve" if copies == 1 else f"serve-{copies}")
        begin = time.monotonic_ns()
        rows = []
        for sink in sinks:
            rows.append(dict(go_ns=time.monotonic_ns() - begin))
            sink.send("go")
        for sink, row in zip(sinks, rows):
            row.update(timings("seed", sink.expect("received", 4)))
            row["reply_ns"] = time.monotonic_ns() - begin
        elapsed = rows[-1]["reply_ns"]
        end = rusage.sample(pid)
        for sink, row in zip(sinks, rows):
            sink.send("verify")
            row.update(arrivals(sink.expect("arrival", 15)))
            require(row["arrival_ns"] < (row["seed_us"] + 1) * 1000, "invalid intervals")
            sink.finish()
    work = trial.report(copies)
    read = end.read_bytes - start.read_bytes
    require(end.cpu_ns >= start.cpu_ns and 0 <= read * 100 <= LENGTH, "invalid warm pass")
    overlap = interval(rows)
    trial.passes += copies
    return dict(diagnostic_only=True, mode=trial.mode, receivers=copies, cache=cache, peers=rows,
                elapsed_ns=elapsed, overlap_ns=overlap, bytes=copies * LENGTH,
                cpu_ns=end.cpu_ns - start.cpu_ns, disk_read=read, footprint=end.footprint, **work)


def compare(peers):
    """Reverse both fanout and sender order; the caller verifies the final sender totals."""
    rows = []
    for index, copies in enumerate(FANOUT + FANOUT[::-1]):
        for trial in peers if index % 2 == 0 else reversed(peers):
            row = sample(trial, copies)
            rows.append(dict(wave=index, **row))
    return rows
