"""Measure the managed process at pipe barriers, independently of its own workers."""

import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import time

from check import ProtocolError, measured, message, require, send
from resources import open_handles, sample

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.baseline import rusage


def validate(base, cycles, count):
    require(len(cycles) == 11, "missing create or reopen")
    for cycle in cycles:
        live = cycle["active"]
        require(live["threads"] >= base["threads"] + count and live["handles"] > base["handles"],
                "missing active resources")
        require(live["sockets"] == base["sockets"], "unconfirmed session opened sockets")
        require(cycle["elapsed_ns"] >= 2_000_000_000 and 0 <= 20 * cycle["cpu_ns"] < cycle["elapsed_ns"],
                "idle process exceeded five percent of one core")
        for field in ("threads", "sockets", "handles"):
            require(cycle["closed"][field] == base[field], "profile retained " + field)


def snapshot(child, name):
    fields = message(child, time.monotonic() + 60).split()
    require(len(fields) == 2 and fields[0] == name and fields[1].isdigit(), "invalid lifecycle barrier")
    return dict(sample(child.pid)._asdict(), handles=open_handles(child.pid), transition_ns=int(fields[1]))


def observe(bench, count):
    with tempfile.TemporaryDirectory(prefix="ito-profile-") as directory, \
            measured(bench, Path(directory) / "client") as child:
        send(child, f"idle\n{count}\n".encode())
        base = snapshot(child, b"baseline")
        cycles = []
        for _ in range(11):
            send(child, b"next\n")
            live = snapshot(child, b"idle")
            start = time.monotonic_ns()
            before = rusage.sample(child.pid)
            time.sleep(2)
            idle = rusage.delta(before, rusage.sample(child.pid))
            elapsed = time.monotonic_ns() - start
            send(child, b"next\n")
            closed = snapshot(child, b"closed")
            cycles.append(dict(active=live, closed=closed, elapsed_ns=elapsed, **idle))
        meter = rusage.Meter()
        meter.observe(child.pid)
        send(child, b"next\n")
        meter.reap(child, "candidate")
        record = dict(diagnostic_only=True, platform=sys.platform, arch=platform.machine(),
                      sessions=count, baseline=base, cycles=cycles)
        try:
            validate(base, cycles, count)
        except ProtocolError:
            print(json.dumps(dict(record, valid=False)), flush=True)
            raise
        print(json.dumps(dict(record, valid=True)), flush=True)


def main():
    bench = Path(os.environ["ITO_LT_BENCH"]).resolve(strict=True)
    if sys.argv[1:] == ["idle"] and sys.platform == "darwin":
        for count in (1, 8):
            observe(bench, count)
    elif sys.argv[1:] in (["download"], ["shares"]) and sys.platform == "linux":
        from download import compare
        compare(bench, shares=sys.argv[1] == "shares")
    elif sys.argv[1:] in (["pieces"], ["pieces-control"]) and sys.platform == "linux":
        from pieces import compare
        compare(bench, control=sys.argv[1] == "pieces-control")
    elif sys.argv[1:] == ["connections"] and sys.platform == "linux":
        from connections import compare
        compare(bench)
    elif sys.argv[1:] == ["playback"] and sys.platform == "linux":
        from playback import compare
        compare(bench)
    else:
        raise ValueError("run via network capacity --profile")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, ProtocolError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"FAIL: managed profile measurement: {error}")
