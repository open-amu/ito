"""Measure download alone and download with playback on one production build.

All four arms must verify in each round. Traffic counts come from replies,
including redundant copies, and must match the receiver exactly.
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
BLOCKS = LENGTH // paced.BLOCK
ARMS = (("download", 16), ("playback", 16), ("download", 100), ("playback", 100))
ORDER = tuple(ARMS[index] for index in (0, 1, 3, 2, 1, 2, 0, 3, 2, 3, 1, 0, 3, 0, 2, 1))
DEADLINE_NS = 45_000_000_000
DUPLICATE_PHASES = ("below_90", "from_90_to_99", "from_99_to_full", "full_before_final_have", "after_final_have")


def parse(report, sent, limit, mode):
    words = report.split()
    reads = 24 if mode == "playback" else 0
    require((mode, limit) in ARMS and len(words) == 9 + reads and words[0] == b"verified",
            "incomplete transfer report")
    received, written, peak, jobs, queue, throttles, blocked, hashes = map(number, words[1:9])
    require(hashes >= reads if reads else hashes == 0, "wrong playback workload")
    require(sent == received and received % paced.BLOCK == 0 and received >= written == LENGTH,
            "unaccounted payload or writes")
    require(jobs >= peak > 0 and queue > 0, "missing native disk counters")
    # This workload has no direct writes. Each 64-job stall can park
    # every peer once, with one interval shared by all of them.
    watermark = (1 << 20) // paced.BLOCK
    require(throttles <= jobs // watermark * limit and bool(throttles) == bool(blocked)
            and blocked < DEADLINE_NS, "invalid receive suspensions")
    waits, starts = [], []
    earliest = 0
    for index, field in enumerate(words[9:]):
        parts = field.split(b",")
        require(len(parts) == 3, "missing read timestamps")
        offset, at, wait = map(number, parts)
        require(offset == index * (5 << 20) and at >= earliest and wait > 0 and at + wait < DEADLINE_NS,
                "unexpected seek offset or order")
        require(index or at * (768 << 10) < paced.BLOCK * 10**9, "late initial demand")
        starts.append(at)
        waits.append(wait)
        earliest = at + wait + 50_000_000
    return dict(waits=waits, starts=starts, playback_hashes=hashes, queue_peak=peak, queue_ns=queue, jobs=jobs,
                throttles=throttles, throttled_ns=blocked)


def verify(r):
    reads = 24 if r["mode"] == "playback" else 0
    require(r["valid"] and r["senders"] == r["limit"] and len(r["waits"]) == reads
            and all(w > 0 for w in r["waits"]) and r["rss_kib"] > 0 and r["jobs"] >= r["queue_peak"] > 0
            and r["cpu_ns"] > 0 and r["logical_bytes"] >= LENGTH and r["disk_bytes"] >= 0
            and r["payload_bytes"] >= LENGTH and r["have_ns"] < DEADLINE_NS
            and r["have_ns"] * r["limit"] * (512 << 10) >= LENGTH * 10**9,
            "unverified or physically impossible sample")
    extra = r["duplicate_sends"]
    after_reply = r["duplicates_requested_after_reply"]
    phases = r["duplicate_by_progress"]
    require(r["request_count"] == BLOCKS + r["repeat_requests"] <= BLOCKS * (1 + paced.MAX_CANCELS)
            and r["send_count"] == BLOCKS + extra and r["payload_bytes"] == r["send_count"] * paced.BLOCK
            and r["repeat_requests"] == extra + r["cancelled_queued"] and r["cancelled_queued"] >= 0
            and 0 <= r["requests_after_reply"] <= r["repeat_requests"]
            and 0 <= after_reply <= extra and 0 <= r["requests_after_reply"] - after_reply <= r["cancelled_queued"]
            and r["cancel_count"] == r["cancelled_queued"] + r["late_cancels"] <= r["request_count"]
            and r["late_cancels"] == r["late_replies"] + r["cancels_after_send"]
            and r["cancels_after_send"] >= 0 and 0 <= r["duplicate_after_cancel"] <= extra
            and 0 <= r["late_replies"] - r["duplicate_after_cancel"] <= BLOCKS
            and 0 <= r["duplicate_blocks"] <= min(extra, BLOCKS) and 1 <= r["max_copies"] <= extra + 1
            and extra <= r["duplicate_blocks"] * (r["max_copies"] - 1)
            and len(phases) == len(DUPLICATE_PHASES) and min(phases) >= 0 and sum(phases) == extra,
            "inconsistent request, cancellation or duplicate counts")


def excess(row):
    return row["payload_bytes"] - LENGTH


def summary(rows):
    require(tuple((r["mode"], r["limit"]) for r in rows) == ORDER, "incomplete comparison")
    for trial_number, row in enumerate(rows, 1):
        require(row["trial"] == trial_number, "wrong trial order")
        verify(row)
    results, investigate = [], []
    for mode, limit in ARMS:
        arm = [r for r in rows if (r["mode"], r["limit"]) == (mode, limit)]
        speed = median(Fraction(LENGTH * 10**9, r["have_ns"]) for r in arm)
        over = [r["trial"] for r in arm if excess(r) * 20 > LENGTH]
        if mode == "download":
            investigate.extend(over)
        counts = {key: sum(r[key] for r in arm) for key in (
            "request_count", "repeat_requests", "requests_after_reply", "send_count", "cancel_count",
            "late_cancels", "late_replies", "cancelled_queued", "cancels_after_send", "payload_bytes",
            "duplicate_sends", "duplicate_after_cancel", "duplicate_blocks", "duplicates_requested_after_reply")}
        phases = [sum(column) for column in zip(*(r["duplicate_by_progress"] for r in arm), strict=True)]
        results.append(dict(mode=mode, limit=limit, bytes_s=round(speed), rss_kib=median(r["rss_kib"] for r in arm),
                            wait_ns=percentiles(w for r in arm for w in r["waits"]) if mode == "playback" else None,
                            cpu_s_gib=median(r["cpu_ns"] for r in arm) * (1 << 30) / LENGTH / 1e9,
                            disk_bytes=median(r["disk_bytes"] for r in arm),
                            logical_bytes=median(r["logical_bytes"] for r in arm),
                            queue_peak=max(r["queue_peak"] for r in arm),
                            queue_mean_ns=sum(r["queue_ns"] for r in arm) // sum(r["jobs"] for r in arm),
                            throttles=sum(r["throttles"] for r in arm),
                            throttled_ns=sum(r["throttled_ns"] for r in arm),
                            duplicate_bytes=counts["duplicate_sends"] * paced.BLOCK,
                            duplicate_by_progress=dict(zip(DUPLICATE_PHASES, phases, strict=True)),
                            max_copies=max(r["max_copies"] for r in arm), over_five_percent=over, **counts))
    return dict(results=results, investigate=sorted(investigate))


def high_water(pid):
    fields, = [line.split() for line in (Path("/proc") / str(pid) / "status").read_text().splitlines()
               if line.startswith("VmHWM:")]
    require(len(fields) == 3 and fields[2] == "kB" and fields[1].isdigit(), "missing resident peak")
    return int(fields[1])


def trial(bench, address, limit, mode):
    import connections_peer as peer
    require(peer.LENGTH == LENGTH and sorted(peer.RATES) == [256 << 10, 768 << 10], "wrong peer workload")
    with tempfile.TemporaryDirectory(prefix="ito-connections-") as directory, ExitStack() as stack:
        root = Path(directory) / "client"
        child = stack.enter_context(measured(bench, root))
        tracker = stack.enter_context(endpoint(address))
        seeds = [stack.enter_context(endpoint(address)) for _ in range(limit)]
        topic = paced.torrent(root / "sample.torrent", peer.PIECE, length=LENGTH)
        send(child, f"connections\n{tracker.getsockname()[1]}\n{limit}\n{mode}\n".encode())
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
            result = parse(message(child, time.monotonic() + 45), wire["payload_bytes"], limit, mode)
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
    require(int((ROOT / "limits/bt_session_connections.inc").read_text(encoding="ascii")) == 200,
            "connections requires the production ceiling of 200")
    sys.path.append(str(ROOT / "tools/native"))
    from wan_isolation import ADDRESS, verify_target
    verify_target()
    os.environ["ITO_ISOLATED_WAN"] = "1"
    rows = []
    for number, (mode, limit) in enumerate(ORDER, 1):
        label = dict(diagnostic_only=True, trial=number, limit=limit, mode=mode)
        try:
            row = trial(bench, ADDRESS, limit, mode)
            verify_target()
            entry = dict(label, valid=True, **row)
            verify(entry)
        except Exception:
            print(json.dumps(dict(label, valid=False)), flush=True)
            raise
        entry.update(duplicate_bytes=excess(entry), over_five_percent=excess(entry) * 20 > LENGTH)
        rows.append(entry)
        print(json.dumps(rows[-1], separators=(",", ":")), flush=True)
    print(json.dumps(dict(diagnostic_only=True, arch=platform.machine(), **summary(rows))), flush=True)
