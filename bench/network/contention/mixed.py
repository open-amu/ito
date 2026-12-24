"""Short loopback diagnostic. A shared second is not proof of overlapping system calls."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

from bench.baseline import rusage
from bench.network.throughput.fixtures import GIB, MIB, check
from .arrivals import distribution
from .check import transfer

SECONDS = 4
RATE = 16 * MIB
PROGRESS = ("write_bytes", "accepted_bytes", "upload_bytes", "meter_bytes")
COUNTERS = (*PROGRESS, "upload_hits", "upload_misses", "jobs")


def playback(record, active):
    """Only count completed reads wholly inside a progressing interval, even at either clock bound."""
    offers = record["playback"]["arrivals"]
    check(len(offers) == 4 * SECONDS)
    first, last = record["start_bounds_ns"]
    check(0 <= first <= last)
    rows = record["timeline"]
    # Candidate and receiver samples have different capture times. Exclude
    # the entire collection cost from both edges to cover both participants.
    spans = [(rows[i-1]["elapsed_ns"] + rows[i-1]["sample_ns"],
              rows[i]["elapsed_ns"] - rows[i]["sample_ns"]) for i in active]
    completed = [row for row in offers if row["outcome"] == 0]
    within = []
    for row in completed:
        due = row["ordinal"] * 250_000_000
        begin = first + due + row["lag_ns"]
        end = last + due + row["elapsed_ns"]
        if any(left <= begin and end <= right for left, right in spans):
            within.append(row["ordinal"])
    return dict(active_reads=within, start_lag_ns=distribution(row["lag_ns"] for row in offers),
                execution_ns=distribution(row["elapsed_ns"] - row["lag_ns"] for row in completed))


def summarize(record):
    """Do not treat separate directions in different seconds as a concurrent transfer."""
    check(record["sampling_protocol"] == 2 and record["warmup"] == 0)
    check(record["length"] == GIB and record["piece_bytes"] == MIB)
    check(record["rate_bytes"] == RATE and record["seconds"] == SECONDS)
    rows = record["timeline"]
    check(len(rows) == SECONDS + 1 and all(s["second"] == i for i, s in enumerate(rows)))
    check(all(rows[0][key] == 0 for key in COUNTERS))
    active = []
    for before, after in zip(rows, rows[1:]):
        check(after["elapsed_ns"] > before["elapsed_ns"])
        check(all(before[key] <= after[key] for key in COUNTERS))
        if all(before[key] < after[key] for key in PROGRESS):
            active.append(after["second"])
    # Queued hits also contribute to upload_hits. Retain worker jobs separately.
    result = dict(valid=record["valid"] and bool(active), active_seconds=active,
                  **{key: rows[-1][key] for key in COUNTERS})
    if "playback" in record:
        result.update(playback(record, active))
        result["valid"] = result["valid"] and bool(result["active_reads"])
    return result


def run(workload, service):
    # The source generates bytes in memory. Neither the logical length nor
    # the nominal rate times duration measures actual device writes.
    meter = rusage.Meter() if sys.platform == "darwin" else None
    check(service in ("owner", "pump", "wait"))
    profile = "mixed-wait" if service == "wait" else "mixed"
    record = transfer(Path(os.environ["ITO_LT_BENCH"]), workload, service != "owner",
                      profile=profile, seconds=SECONDS, piece_bytes=MIB, length=GIB,
                      rate=RATE, checkpoint=meter.observe if meter else None,
                      reap=meter.reap if meter else None)
    record.update(diagnostic_only=True, workload=workload, host=service)
    try:
        summary = summarize(record)
        if meter:
            summary["process"] = meter.metrics(0, SECONDS)
            record["through_retirement"] = rusage.delta(meter.observations[0], meter.observations[-2])
    except (KeyError, ValueError):
        print(json.dumps(dict(record, valid=False, rejected="integrity")), flush=True)
        raise
    record.update(valid=summary["valid"], summary=summary)
    print(json.dumps(record), flush=True)
    check(record["valid"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("workload", choices=("duplex", "playback"))
    parser.add_argument("service", choices=("owner", "pump", "wait"))
    args = parser.parse_args()
    try:
        run(args.workload, args.service)
    except (KeyError, OSError, ValueError, subprocess.SubprocessError):
        sys.exit("FAIL: invalid mixed transfer")
