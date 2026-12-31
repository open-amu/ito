"""Compare four effective connection grants on one release build.

Only isolated Linux runs with the trial ceiling and all 16 verified samples
can select a value. No product setting is inferred from an incomplete run.
"""

import json
import os
import platform
import sys
import tempfile
import time
from contextlib import ExitStack
from fractions import Fraction
from pathlib import Path
from statistics import median

import paced
from check import finish, measured, message, require, send
from download import ROOT, counters, endpoint
from resources import sample
from waits import number, percentiles

LENGTH = 128 << 20
LIMITS = (16, 32, 64, 100)
ORDER = (16, 32, 100, 64, 32, 64, 16, 100, 64, 100, 32, 16, 100, 16, 64, 32)
DEADLINE_NS = 45_000_000_000


def parse(report, sent, limit):
    words = report.split()
    require(len(words) == 32 and words[0] == b"verified", "incomplete transfer report")
    received, written, peak, jobs, queue, throttles, blocked = map(number, words[1:8])
    require(sent == received and received % paced.BLOCK == 0 and received >= written == LENGTH,
            "unaccounted payload or writes")
    require(jobs >= peak > 0 and queue > 0, "missing native disk counters")
    # This workload has no direct writes. Each 64-job stall can park
    # every peer once, with one interval shared by all of them.
    watermark = (1 << 20) // paced.BLOCK
    require(limit in LIMITS and throttles <= jobs // watermark * limit
            and bool(throttles) == bool(blocked) and blocked < DEADLINE_NS, "invalid receive suspensions")
    waits, starts = [], []
    earliest = 0
    for index, field in enumerate(words[8:]):
        parts = field.split(b",")
        require(len(parts) == 3, "missing read timestamps")
        offset, at, wait = map(number, parts)
        require(offset == index * (5 << 20) and at >= earliest and wait > 0 and at + wait < DEADLINE_NS,
                "unexpected seek offset or order")
        require(index or at * (768 << 10) < paced.BLOCK * 10**9, "late initial demand")
        starts.append(at)
        waits.append(wait)
        earliest = at + wait + 50_000_000
    return dict(waits=waits, starts=starts, queue_peak=peak, queue_ns=queue, jobs=jobs,
                throttles=throttles, throttled_ns=blocked)


def summary(rows):
    require(tuple(r["limit"] for r in rows) == ORDER, "incomplete comparison")
    for r in rows:
        require(r["valid"] and r["senders"] == r["limit"] and len(r["waits"]) == 24
                and min(r["waits"]) > 0 and r["rss_kib"] > 0 and r["jobs"] >= r["queue_peak"] > 0
                and r["cpu_ns"] > 0 and r["logical_bytes"] >= LENGTH and r["disk_bytes"] >= 0
                and r["payload_bytes"] >= LENGTH and r["have_ns"] < DEADLINE_NS
                and r["have_ns"] * r["limit"] * (512 << 10) >= LENGTH * 10**9,
                "unverified or physically impossible sample")
    results = []
    rates = []
    for limit in LIMITS:
        arm = [r for r in rows if r["limit"] == limit]
        speed = median(Fraction(LENGTH * 10**9, r["have_ns"]) for r in arm)
        rates.append(speed)
        results.append(dict(limit=limit, bytes_s=round(speed), rss_kib=median(r["rss_kib"] for r in arm),
                            wait_ns=percentiles(w for r in arm for w in r["waits"]),
                            cpu_s_gib=median(r["cpu_ns"] for r in arm) * (1 << 30) / LENGTH / 1e9,
                            disk_bytes=median(r["disk_bytes"] for r in arm),
                            logical_bytes=median(r["logical_bytes"] for r in arm),
                            queue_peak=max(r["queue_peak"] for r in arm),
                            queue_mean_ns=sum(r["queue_ns"] for r in arm) // sum(r["jobs"] for r in arm),
                            throttles=sum(r["throttles"] for r in arm),
                            throttled_ns=sum(r["throttled_ns"] for r in arm)))
    base = results[0]
    for row, speed in zip(results, rates, strict=True):
        row["eligible"] = (speed * 100 > 95 * max(rates)
                           and row["rss_kib"] * 10 <= base["rss_kib"] * 11
                           and row["wait_ns"][1] * 10 <= base["wait_ns"][1] * 11)
    return dict(chosen=next((r["limit"] for r in results if r["eligible"]), 16), results=results)


def high_water(pid):
    fields, = [line.split() for line in (Path("/proc") / str(pid) / "status").read_text().splitlines()
               if line.startswith("VmHWM:")]
    require(len(fields) == 3 and fields[2] == "kB" and fields[1].isdigit(), "missing resident peak")
    return int(fields[1])


def trial(bench, address, limit):
    import connections_peer as peer
    require(peer.LENGTH == LENGTH and sorted(peer.RATES) == [256 << 10, 768 << 10], "wrong peer workload")
    with tempfile.TemporaryDirectory(prefix="ito-connections-") as directory, ExitStack() as stack:
        root = Path(directory) / "client"
        child = stack.enter_context(measured(bench, root))
        tracker = stack.enter_context(endpoint(address))
        seeds = [stack.enter_context(endpoint(address)) for _ in range(limit)]
        topic = paced.torrent(root / "sample.torrent", peer.PIECE, length=LENGTH)
        send(child, f"connections\n{tracker.getsockname()[1]}\n{limit}\n".encode())
        identity = peer.announce(tracker, seeds, topic)
        armed = []
        before = {}

        def start():
            require(not armed and message(child, time.monotonic() + 15) == b"armed 0", "missing gate")
            require(sample(child.pid).sockets == limit, "wrong peer count at the gate")
            before.update(counters(child.pid))
            send(child, b"next\n")
            require(message(child, time.monotonic() + 15) == b"started", "gate not acknowledged")
            armed.append(time.monotonic_ns())
            return armed[0]

        with peer.supply(seeds, topic, identity, start) as wire:
            require(armed == [wire["start_ns"]] and wire["senders"] == limit, "missing peer")
            require(0 < wire["have_ns"] <= time.monotonic_ns() - armed[0], "invalid verification time")
            send(child, f"{wire['payload_bytes']}\n".encode())
            result = parse(message(child, time.monotonic() + 45), wire["payload_bytes"], limit)
            after = counters(child.pid)
            cost = {key: after[key] - before[key] for key in before}
            require(min(cost.values()) >= 0 and cost.pop("timestamp_ns") >= wire["have_ns"],
                    "inconsistent process measurements")
            rss = high_water(child.pid)
            send(child, b"next\n")
            require(message(child, time.monotonic() + 45) == b"closed 0", "missing shutdown")
            require(sample(child.pid).sockets == 0, "peer socket survived shutdown")
            send(child, b"next\n")
            finish(child, time.monotonic() + 15)
        paced.verify(root, length=LENGTH, managed=False)
        return dict(**result, rss_kib=rss, **cost, **wire)


def compare(bench):
    require(int((ROOT / "limits/bt_session_connections.inc").read_text(encoding="ascii")) == max(LIMITS),
            "connections requires the isolated trial ceiling of 100")
    sys.path.append(str(ROOT / "tools/native"))
    from wan_isolation import ADDRESS, verify_target
    verify_target()
    os.environ["ITO_ISOLATED_WAN"] = "1"
    rows = []
    for number, limit in enumerate(ORDER, 1):
        label = dict(diagnostic_only=True, trial=number, limit=limit)
        try:
            row = trial(bench, ADDRESS, limit)
            verify_target()
        except Exception:
            print(json.dumps(dict(label, valid=False)), flush=True)
            raise
        rows.append(dict(label, valid=True, **row))
        print(json.dumps(rows[-1], separators=(",", ":")), flush=True)
    print(json.dumps(dict(diagnostic_only=True, arch=platform.machine(), **summary(rows))), flush=True)
