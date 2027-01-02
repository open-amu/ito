"""Measure a managed multi-file download on two builds in the same isolated Linux namespace.

Time from releasing the client to sending its first complete block includes parsing,
opening the profile, adding the torrent and connecting. The download rate uses the
first request through verified completion, including the client's 100 ms poll.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import socket
from statistics import median
import struct
import subprocess
import sys
import tempfile
import time

from check import measured, require, send
from download import ROOT, endpoint
from file_payload import prepare, verify
from piece_peer import BLOCK, deliver, handshake
from pieces import barrier
import workload
from bench.baseline import rusage


WIDTH = {256: 1 << 20, 2000: BLOCK}
ORDER = (("before", 256), ("after", 256), ("after", 256), ("before", 256),
         ("before", 256), ("after", 256)) + (("after", 2000),) * 3


def measurements(count, started, requested, first, sent, verified, cpu, peak, recovery):
    require(0 < started <= requested <= first <= sent <= verified and requested < sent,
            "invalid transfer clocks")
    require(peak > 0 and cpu > 0, "missing process usage")
    require((count == 2000) == (recovery is not None), "missing or unexpected reopen")
    length = count * WIDTH[count]
    result = dict(bytes=length, cpu_ns=cpu, peak_rss_kib=peak,
                  first_request_ns=requested - started, first_byte_ns=first - started,
                  elapsed_ns=verified - started, sent_ns=sent - requested, download_ns=verified - requested,
                  bytes_s=length * 10**9 / (verified - requested),
                  sent_bytes_s=length * 10**9 / (sent - requested))
    if recovery is not None:
        opened, complete = recovery
        require(0 < opened < complete, "invalid reopen or recheck time")
        result.update(reopen_ns=opened, reopen_recheck_ns=complete)
    return result


def summary(rows):
    require(tuple((row["candidate"], row["files"]) for row in rows) == ORDER, "missing or misordered trial")
    result = []
    for arm, count in dict.fromkeys(ORDER):
        group = [row for row in rows if row["candidate"] == arm and row["files"] == count]
        require(all(row["valid"] and row["checked_bytes"] == row["bytes"] == count * WIDTH[count]
                    for row in group), "invalid trial")
        fields = ("first_request_ns", "first_byte_ns", "sent_ns", "download_ns", "elapsed_ns",
                  "bytes_s", "sent_bytes_s", "cpu_ns", "peak_rss_kib")
        if count == 2000:
            fields += ("reopen_ns", "reopen_recheck_ns")
        result.append(dict(candidate=arm, files=count, bytes=count * WIDTH[count], trials=len(group),
                           **{key: median(row[key] for row in group) for key in fields}))
    return result


def peak_rss(pid):
    # VmHWM belongs to this live address space, before shutdown and any
    # reopen. Keep wait4's independent whole-process maximum as well.
    lines = (Path("/proc") / str(pid) / "status").read_text().splitlines()
    fields = next((line.split() for line in lines if line.startswith("VmHWM:")), [])
    require(len(fields) == 3 and fields[2] == "kB" and fields[1].isdigit() and int(fields[1]) > 0,
            "missing Linux high water mark")
    return int(fields[1])


def transfer(child, source, topic, peer, count, replies):
    seed, _ = source.accept()
    with seed, seed.makefile("rb") as stream:
        seed.settimeout(15)
        seed.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        handshake(stream, seed.sendall, topic, peer, receiver=False)
        require(count % 8 == 0, "partial bitfield")
        seed.sendall(struct.pack("!IB", 1 + count // 8, 5) + b"\xff" * (count // 8) + struct.pack("!IB", 1, 1))
        first = None

        def supply(packet):
            nonlocal first
            seed.sendall(packet)
            if first is None:
                first = time.monotonic_ns()

        requested = deliver(stream, supply, WIDTH[count], range(count), prepared=replies)
        sent = time.monotonic_ns()
        require(barrier(child, b"verified") == 0, "incomplete download")
        verified = time.monotonic_ns()
        verified_peak = peak_rss(child.pid)
        send(child, b"next\n")
        return (requested, first, sent, verified), verified_peak


def trial(bench, address, count):
    with tempfile.TemporaryDirectory(prefix="ito-files-") as directory, \
            measured(bench, Path(directory) / "client") as child, \
            endpoint(address) as tracker, endpoint(address) as source:
        work = Path(directory) / "client"
        data, topic, replies = prepare(count, WIDTH[count])
        (work / "sample.torrent").write_bytes(data)
        before = peak_rss(child.pid)
        mode = "managed" if count == 256 else "files"
        instruction = f"{mode}\n{tracker.getsockname()[1]}\n".encode()
        started = time.monotonic_ns()
        send(child, instruction)
        peer = workload.announce(tracker, source.getsockname()[1], topic)
        times, verified_peak = transfer(child, source, topic, peer, count, replies)
        recovery = None
        if mode == "files":
            opened = barrier(child, b"opened")
            send(child, b"next\n")
            recovery = opened, barrier(child, b"rechecked")
            send(child, b"next\n")
        cpu, peak = rusage.wait(child, seconds=45)
        require(not child.stdout.read(1), "extra measurements")
        checked = verify(work, count, WIDTH[count])
        require(checked == count * WIDTH[count], "incomplete byte verification")
        return dict(checked_bytes=checked, supervisor_pid=os.getpid(), client_pid=child.pid,
                    initial_peak_rss_kib=before, verified_peak_rss_kib=verified_peak,
                    **measurements(count, started, *times, cpu, peak, recovery))


def isolated(bench, count):
    # Reuse of a Python heap that has held 256 MiB of prepared replies
    # can charge that footprint to the next client across fork and exec.
    # This process never owns a packet buffer. The worker runs exactly once.
    result = subprocess.run([sys.executable, "-B", str(Path(__file__).resolve()),
                             "--trial", str(bench), str(count)], stdout=subprocess.PIPE, check=True)
    return json.loads(result.stdout)


def worker(bench, count):
    sys.path.append(str(ROOT / "tools/native"))
    from wan_isolation import ADDRESS, verify_target
    verify_target()
    os.environ["ITO_ISOLATED_WAN"] = "1"
    require(count in WIDTH, "unexpected file count")
    row = trial(bench, ADDRESS, count)
    verify_target()
    print(json.dumps(row), flush=True)


def compare(before, after):
    clients = dict(before=before.resolve(strict=True), after=after.resolve(strict=True))
    builds = {}
    for arm, path in clients.items():
        with path.open("rb") as binary:
            builds[arm] = hashlib.file_digest(binary, "sha256").hexdigest()
    require(builds["before"] != builds["after"], "expected two distinct builds")
    rows = []
    for index, (arm, count) in enumerate(ORDER):
        case = dict(candidate=arm, files=count, piece_bytes=WIDTH[count], binary_sha256=builds[arm],
                    diagnostic_only=True, sample=index + 1)
        try:
            row = dict(**case, **isolated(clients[arm], count), valid=True)
        except Exception:
            print(json.dumps(dict(**case, valid=False)), flush=True)
            raise
        rows.append(row)
        print(json.dumps(row), flush=True)
    print(json.dumps(dict(medians=summary(rows), diagnostic_only=True, valid=True)), flush=True)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--trial"] and len(sys.argv) == 4:
        worker(Path(sys.argv[2]).resolve(strict=True), int(sys.argv[3]))
        sys.exit(0)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", required=True, type=Path)
    parser.add_argument("--after", required=True, type=Path)
    args = parser.parse_args()
    compare(args.before, args.after)
