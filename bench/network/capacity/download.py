"""Compare host loops in paired order. Linux VM diagnostics never certify a baseline."""

import json
import os
from pathlib import Path
import platform
import socket
import statistics
import sys
import tempfile
import time

import workload
from check import finish, measured, message, require, send

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))
from bench.network.wan.linux import cpu

ORDER = ("manual", "managed", "managed", "manual") * 2


def summary(samples):
    require(tuple(row["mode"] for row in samples) == ORDER, "unbalanced pairs")
    require(all(row["valid"] and row["bytes"] == workload.LENGTH and row["cpu_ns"] > 0
                and row["disk_bytes"] >= 0 and row["elapsed_ns"] > 0 for row in samples),
            "invalid download")
    arms = {}
    for mode in ("manual", "managed"):
        group = [row for row in samples if row["mode"] == mode]
        arms[mode] = dict(
            cpu_s_gib=statistics.median(row["cpu_ns"] / 1e9 * (1 << 30) / row["bytes"] for row in group),
            disk_bytes_gib=statistics.median(row["disk_bytes"] * (1 << 30) / row["bytes"] for row in group),
            bytes_s=statistics.median(row["bytes"] * 1e9 / row["elapsed_ns"] for row in group))
    return dict(**arms, cpu_ratio=arms["managed"]["cpu_s_gib"] / arms["manual"]["cpu_s_gib"])


def counters(pid):
    data = (Path("/proc") / str(pid) / "io").read_text()
    io = dict(row.split(": ") for row in data.splitlines())
    return dict(cpu_ns=cpu(pid), disk_bytes=int(io["write_bytes"]), logical_bytes=int(io["wchar"]),
                timestamp_ns=time.monotonic_ns())


def endpoint(address):
    listener = socket.socket()
    listener.bind((address, 0))
    listener.settimeout(45)
    listener.listen(1)
    return listener


def trial(bench, address, mode):
    with tempfile.TemporaryDirectory(prefix="ito-profile-") as directory, \
            measured(bench, Path(directory) / "client") as child, \
            endpoint(address) as tracker, endpoint(address) as seed:
        work = Path(directory) / "client"
        topic = workload.torrent(work / "sample.torrent")
        send(child, f"{mode}\n{tracker.getsockname()[1]}\n".encode())
        peer = workload.announce(tracker, seed.getsockname()[1], topic)
        client, _ = seed.accept()
        with client:
            start = workload.supply(client, topic, peer, lambda: counters(child.pid))
            require(message(child, time.monotonic() + 30) == b"verified 0", "missing completion")
            end = counters(child.pid)
            send(child, b"next\n")
            finish(child, time.monotonic() + 45)
        workload.verify(work)
        values = {key: end[key] - start[key] for key in start}
        require(min(values.values()) >= 0, "backwards counters")
        return dict(mode=mode, valid=True, bytes=workload.LENGTH, elapsed_ns=values.pop("timestamp_ns"), **values)


def compare(bench):
    sys.path.append(str(ROOT / "tools/native"))
    from wan_isolation import ADDRESS, verify_target
    verify_target()
    os.environ["ITO_ISOLATED_WAN"] = "1"
    samples = []
    for mode in ORDER:
        try:
            row = trial(bench, ADDRESS, mode)
            verify_target()
        except Exception:
            print(json.dumps(dict(mode=mode, valid=False, diagnostic_only=True)), flush=True)
            raise
        samples.append(row)
        print(json.dumps(dict(row, diagnostic_only=True)), flush=True)
    print(json.dumps(dict(diagnostic_only=True, platform=sys.platform, arch=platform.machine(),
                          pairs=len(ORDER) // 2, paced_bytes_s=workload.RATE, **summary(samples))), flush=True)
