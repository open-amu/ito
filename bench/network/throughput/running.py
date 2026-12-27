"""One bounded Windows transfer with live checkpoints and verified playback."""

from ctypes import wintypes as w
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

from bench.baseline.stats import latency
from bench.file_io.counters import observe
from tools.windows.fixtures import api
from tools.windows.volume import local_directory

from .channel import Channel, counters, supervisor
from .fixtures import GIB, MIB, check, check_split, prepare_fixture
from .peer import Peer, verify as verify_payloads

LENGTH = 4 * GIB
TIMEOUT = 180
NS = 1_000_000_000
SHA256 = "6693785bb3b0a58ec73c6fa99d85a41ded31cf6a1d25bf9dc2615f7b68d991df"

# Keep the two independent stream digests fixed, regardless of file boundaries.
STREAMS = {LENGTH: (56, SHA256),
           1792 * MIB: (24, "1a15869fcb45c44c735a12cdf97b1c9f1984e248aebd08c9cfd299a848b958b2")}


def collect(child, deadline):
    """Bound the pipe even on a stalled child. Peer owns termination and reaping."""
    output = bytearray()
    while supervisor.ready(child.stdout, deadline):
        data = os.read(child.stdout.fileno(), 65536)
        if not data:
            check(child.wait(timeout=max(0, deadline - time.monotonic())) == 0)
            return output.decode("ascii")
        check(len(output) + len(data) <= 4 * MIB and data.isascii())
        output.extend(data)
    raise TimeoutError("checkpoint trace deadline")


def transfer(root, count, length):
    files = [] if count == 1 else [str(count)]
    split = [] if count == 1 else [str(count), str(length // count // MIB)]
    seed = Path(os.environ["ITO_LT_SEED"]).resolve(strict=True)
    bench = Path(os.environ["ITO_LT_BENCH"]).resolve(strict=True)
    torrent, expected = prepare_fixture(seed, root / "fixtures", MIB, length, count=count)
    check(expected == STREAMS[length][1])
    with Peer(root / "source", seed, "window", "source", str(MIB), str(length),
              torrent, str(TIMEOUT), *files) as source:
        channel = Channel(source.child, TIMEOUT)
        port, topic = channel.source()
        with Peer(root / "candidate", bench, "checkpoints", port, topic, *split) as peer:
            with observe(peer.child) as usage:
                peer.send("go")
                output = collect(peer.child, time.monotonic() + TIMEOUT)
        source.send("sent")
        check(counters(channel.expect("sent"), 4) == [length, 0, 0, 0])
        source.send("retire")
        check(not channel.expect("retired"))
        source.send("exit")
        source.finish()
    rows = decode(output, count > 1)
    verify_payloads(root / "candidate", rows.pop("payload", []), count, length // count, expected)
    return rows, usage


def decode(output, multiple=False):
    widths = dict(transfer=2, save=5, flush=3, detach=3, close=3, sample=3, read=6)
    if multiple:
        widths.update(payload=3, batches=2, batch=2)
    rows = {tag: [] for tag in widths}
    for line in output.splitlines():
        tag, *fields = line.split(" ")
        check(tag in widths)
        values = counters(fields, widths[tag])
        if tag not in ("payload", "batches", "batch"):
            check(values[0] <= values[1] <= TIMEOUT * NS)
        rows[tag].append(values)
    check(all(values for tag, values in rows.items() if tag != "batch"))
    return rows


def summarize(rows, length=LENGTH):
    """Keep periodic reads separate from additional reads woken at flush entry."""
    check(len(rows["transfer"]) == 1)
    start, retired = rows["transfer"][0]
    samples = rows["sample"]
    finish = samples[-1][1]
    check(start + 60 * NS < finish <= retired and samples[-1][2] == length)
    last, progress = start, 0
    for before, after, verified in samples:
        check(last <= before and progress < length and progress <= verified <= length and verified % MIB == 0)
        last, progress = after, verified

    saves = rows["save"]
    check(len(saves) >= 3 and saves[0][1] <= start and saves[0][3:] == [0, 0])
    for index, (before, after, serial, pieces, network) in enumerate(saves):
        check(serial == index + 1 and pieces * MIB <= network <= length)
        if index:
            previous = saves[index - 1]
            check(start < before <= after < finish and before >= previous[0] + 30 * NS)
            check(previous[3] < pieces < length // MIB)
        flushed = [n for a, b, n in rows["flush"] if before <= a <= b <= after]
        check(len(flushed) == 1 and pieces * MIB <= flushed[0] < length)
    check(len(rows["close"]) == 1 and rows["close"][0][0] >= retired)
    check(rows["close"][0][2] == length and rows["detach"][-1][2] == length)
    last, written = 0, 0
    for before, after, count in rows["flush"]:
        check(last <= before and written <= count <= length)
        last, written = after, count
    # Stopping the writer can request another flush after full possession.
    check(any(start <= a <= b <= retired and n == length for a, b, n in rows["flush"]))

    normal = []
    last = start
    for before, poll, ready, wake, busy, offset in rows["read"]:
        check(last <= before <= poll <= ready <= retired and wake <= length)
        check(offset % 65536 == 0 and offset < length)
        last = ready
        if not wake and ready <= finish:
            normal.append(ready - before)
    check(normal)
    for a, b in zip([start] + [s[1] for s in saves[1:]], [s[0] for s in saves[1:]] + [finish]):
        check(any(a <= r[0] and r[2] <= b and not r[3] for r in rows["read"]))
    return dict(elapsed_ns=finish - start, mib_s=length * NS / MIB / (finish - start),
                regular_reads=len(normal), read_ns=latency(normal), max_read_ns=max(normal),
                flushes=[overlaps(row, rows) for row in rows["flush"]])


def overlaps(flush, rows):
    """Credit only time within a measured wait, even for reads woken by a flush."""
    before, after, written = flush
    return dict(start_ns=before, duration_ns=after - before, written=written,
                reads_ns=[min(after, end) - max(before, start)
                          for start, _, end, *_ in rows["read"] if start < after and end > before],
                polls_ns=[min(after, end) - max(before, poll)
                          for _, poll, end, *_ in rows["read"] if poll < after and end > before],
                samples_ns=[min(after, end) - max(before, start)
                            for start, end, _ in rows["sample"] if start < after and end > before])


def check_batches(rows, count, length):
    """Cross-check the writer's counters from the ordered batch trace."""
    width = 8 * MIB
    last, previous, switches = 0, 0, 0
    requests = [0] * count
    for written, file_id in rows["batch"]:
        check(last < written <= length and 1 <= file_id <= count)
        requests[file_id - 1] += 1
        check(sum(requests) * width <= written)
        switches += int(previous != 0 and file_id != previous)
        last, previous = written, file_id
    check(requests == [length // count // width] * count)
    check(rows["batches"] == [[len(rows["batch"]), switches]])


def main(count, length):
    check(sys.platform == "win32" and not os.environ.get("CI"))
    check(not api("shell32", "IsUserAnAdmin", w.BOOL)())
    cap, sha256 = STREAMS[length]
    parent = Path(__file__).resolve().parents[3] / "target"
    check(local_directory(parent) and shutil.disk_usage(parent).free >= length + GIB)
    subprocess.run([sys.executable, "-B", "tools/check.py", "windows-volume", "NTFS", str(parent)],
                   check=True)
    plan = dict(planned_bytes=length, cap_mib_s=cap, piece_bytes=MIB)
    if count > 1:
        plan.update(files=count, file_bytes=length // count)
    print(json.dumps(plan), flush=True)
    with tempfile.TemporaryDirectory(prefix="checkpoints-", dir=parent) as name:
        rows, usage = transfer(Path(name), count, length)
    print(json.dumps(rows), flush=True)
    report = summarize(rows, length)
    if count > 1:
        check_batches(rows, count, length)
        report["batches"], report["batch_switches"] = rows["batches"][0]
    print(json.dumps(dict(**report, **usage, sha256=sha256,
                          cpu_seconds_per_gib=usage["cpu_100ns"] / 1e7 / (length / GIB))), flush=True)


if __name__ == "__main__":
    count, length = 1, LENGTH
    if len(sys.argv) != 1:
        count, file_mib = map(int, sys.argv[1:])
        length = count * file_mib * MIB
        check_split(count, length)
    try:
        main(count, length)
    except (Exception, KeyboardInterrupt):
        print(json.dumps(dict(failed=True, planned_bytes=length)), flush=True)
        raise
