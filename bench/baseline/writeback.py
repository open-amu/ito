"""Vary the number of dirty file regions independently of the bytes written on Darwin."""

import json
import os
from pathlib import Path
import random
import shutil
import tempfile
import time

from bench.baseline import rusage

MIB = 1 << 20
PAGE = MIB // 64
REGION = MIB // 4
COUNT = 9216
# Bracket the 8179-entry sparse table of the published XNU implementation.
CUTS = (0, 1024, 4096, 7168, 8064, 8178, 8179, 8180, 8192, COUNT)


def offsets(layout):
    if layout == "dense":
        return tuple(i * MIB for i in random.Random(41).sample(range(2304), 128))
    if layout not in ("paired", "spread"):
        raise ValueError("unknown layout")
    # Use the same permutation and address span. In each consecutive pair
    # only move the second page into the first region for the control.
    order = random.Random(41).sample(range(COUNT), COUNT)
    shift = REGION // 2 if layout == "paired" else 0
    return tuple(i * REGION - (i % 2) * shift for i in order)


def hint(fd):
    import fcntl
    # Darwin <sys/fcntl.h> F_FLUSH_DATA requests MNT_NOWAIT, not a durability fence.
    fcntl.fcntl(fd, 40, 0)


def stamp():
    import resource
    usage = resource.getrusage(resource.RUSAGE_SELF)
    cumulative = rusage.sample(os.getpid())
    return dict(wall=time.monotonic_ns(), kernel=round(usage.ru_stime * 1e9),
                user=round(usage.ru_utime * 1e9), disk=cumulative.disk_bytes)


def transfer(fd, locations, block, push, sync=False):
    data = bytearray(random.Random(17).randbytes(block))
    calls = []
    pushes = []
    stamps = {0: stamp()}
    for index, offset in enumerate(locations, 1):
        data[:8] = offset.to_bytes(8, "little")
        start = time.monotonic_ns()
        if os.pwrite(fd, data, offset) != block:
            raise ValueError("short write")
        end = time.monotonic_ns()
        calls.append(end - start)
        if push and index % push == 0:
            if sync:
                os.fsync(fd)
            else:
                hint(fd)
            pushes.append(time.monotonic_ns() - end)
        if index in CUTS or index == len(locations):
            stamps[index] = stamp()
    return data, calls, pushes, stamps


def exercise(fd, layout, push, sync):
    locations = offsets(layout)
    block = MIB if layout == "dense" else PAGE
    data, calls, pushes, stamps = transfer(fd, locations, block, push, sync)
    before = time.monotonic_ns()
    os.fsync(fd)
    sync_ns = time.monotonic_ns() - before
    end = stamp()
    for offset in locations:
        data[:8] = offset.to_bytes(8, "little")
        if os.pread(fd, block, offset) != data:
            raise ValueError("payload mismatch")
    timeline = [dict(writes=i, **{k: value - stamps[0][k] for k, value in row.items()})
                for i, row in stamps.items()]
    return dict(diagnostic_only=True, layout=layout, block=block, push=push, sync=sync,
                timeline=timeline, write_ns=calls, push_ns=pushes, sync_ns=sync_ns,
                disk_bytes=end["disk"] - stamps[0]["disk"], verified_bytes=len(calls) * block)


def workspace():
    volume = Path("/System/Volumes/Data")
    info = rusage._inventory("diskutil", "info", "-plist", str(volume))
    root = Path(tempfile.gettempdir()).resolve()
    if (info.get("FilesystemType") != "apfs" or root.stat().st_dev != volume.stat().st_dev
            or os.sysconf("SC_PAGE_SIZE") != PAGE or shutil.disk_usage(root).free < 4 * (1 << 30)):
        raise ValueError("requires local APFS and 16 KiB pages")
    return root


def run(layout, push, sync):
    with tempfile.TemporaryFile(dir=workspace()) as stream:
        fd = stream.fileno()
        os.ftruncate(fd, COUNT * REGION)
        if os.fstat(fd).st_blocks * 512 > MIB:
            raise ValueError("expected sparse file")
        result = exercise(fd, layout, push, sync)
    print(json.dumps(result), flush=True)
