"""One short download for attribution. Never feed this record to baseline acceptance."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from bench.baseline import calibration, rusage
from bench.baseline.rounds import TrialFailure
from .fixtures import MIB, check
from .window import PRESSURE_LENGTH, PRESSURE_LIMIT, PRESSURE_SECONDS, REUSED_FILE_LIMIT, measure

# Retain startup in the timeline. Earlier samples include both connection ramp
# and a short burst before sustained writeback on the development machine.
START = 3


def summarize(record, reuse_slots=False):
    samples = record["timeline"]
    sources = record["source_bytes"]
    if reuse_slots:
        check(MIB <= record.get("reused_file_bytes", 0) <= REUSED_FILE_LIMIT)
    else:
        check("reused_file_bytes" not in record)
    check(len(samples) == PRESSURE_SECONDS + 1 and samples[0]["second"] == 0)
    check(record["limit_bytes_s"] == PRESSURE_LIMIT and record["length"] == PRESSURE_LENGTH)
    check(record["piece_bytes"] == MIB and record["plaintext_peers"] == record["source_count"] == 4)
    check(all(s["second"] == i and (i == 0 or s["elapsed_ns"] > samples[i-1]["elapsed_ns"])
              for i, s in enumerate(samples)))
    check(all(s["connected"] == 4 and s["upload_bytes"] == s["disk_upload_bytes"] == 0
              and s["accepted_bytes"] % MIB == 0 for s in samples))
    check(samples[0]["accepted_bytes"] == 0 < samples[-1]["accepted_bytes"] < PRESSURE_LENGTH)
    # The source totals include in-flight data up to candidate retirement.
    check(len(sources) == 4 and min(sources) > 0 and sum(sources) >= samples[-1]["accepted_bytes"])
    window = calibration.measure(samples, START, PRESSURE_SECONDS)
    first, last = samples[START], samples[-1]

    def delta(key):
        check(all(a[key] <= b[key] for a, b in zip(samples, samples[1:])))
        return last[key] - first[key]

    delta("accepted_bytes")
    check(all(len(s["batches"]) == 65 for s in samples))
    check(all(all(x <= y for x, y in zip(a["batches"], b["batches"]))
              for a, b in zip(samples, samples[1:])))
    turns = [b - a for a, b in zip(first["batches"], last["batches"])]
    disk_requests = sum(n * count for n, count in enumerate(turns))
    jobs = delta("jobs")
    check(disk_requests > 0 and jobs > 0)
    return dict(window, jobs=jobs, queue_ns_per_job=delta("queue_ns") / jobs,
                throttled_ns=delta("throttled_ns"), service_ns=delta("service_ns"),
                empty_turns=turns[0], nonempty_turns=sum(turns[1:]), disk_requests=disk_requests,
                write_bytes=delta("write_bytes"), read_bytes=delta("read_bytes"))


def run(mode, reuse_slots=False):
    check(mode in ("owner", "pump"))
    workload = "reuse" if reuse_slots else "pressure"
    # Only Darwin has a verified process accounting backend for this experiment.
    meter = rusage.Meter() if sys.platform == "darwin" else None
    with tempfile.TemporaryDirectory(prefix="ito-pressure-") as directory:
        root = Path(directory).resolve()
        required = REUSED_FILE_LIMIT if reuse_slots else PRESSURE_LENGTH
        check(shutil.disk_usage(root).free >= 2 * required)
        record = measure(native=Path(os.environ["ITO_LT_SEED"]),
                         managed=Path(os.environ["ITO_LT_BENCH"]),
                         fixtures=root / "fixtures", root=root, mode=workload,
                         piece_bytes=MIB, peers=4, direction="download", cache="none",
                         length=PRESSURE_LENGTH, seconds=PRESSURE_SECONDS, pump=mode == "pump",
                         checkpoint=meter.observe if meter else lambda pid, second: True,
                         prepare_cache=None,
                         reap=meter.reap if meter else lambda child, role: child.wait(timeout=60))
    record.update(diagnostic_only=True, host=mode, start=START, stop=PRESSURE_SECONDS,
                  sampling_protocol=2, reuse_slots=reuse_slots)
    try:
        if meter:
            # The per-second disk counter may lag logical writes. Keep both,
            # including warmup and the separate teardown interval.
            record["process"] = [rusage.delta(meter.observations[0], meter.observations[i])
                                 for i in (*range(PRESSURE_SECONDS + 1), -2)]
        window = summarize(record, reuse_slots)
        if meter:
            resources = meter.metrics(START, PRESSURE_SECONDS)
            record["lifetime"] = {key: resources.pop(key) for key in ("source_cpu_ns", "rss")}
            window.update(resources)
            window.update(calibration.rates(window))
    except (TrialFailure, ValueError, KeyError) as error:
        # Retain completed samples for offline diagnosis without exposing
        # exception text from the host or publishing a rate for a bad run.
        reason = str(error) if isinstance(error, TrialFailure) else "integrity"
        print(json.dumps(dict(record, rejected=reason)), flush=True)
        raise
    print(json.dumps(dict(record, window=window)), flush=True)


if __name__ == "__main__":
    try:
        parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
        parser.add_argument("mode", choices=("owner", "pump"))
        parser.add_argument("--reuse-slots", action="store_true")
        options = parser.parse_args()
        run(options.mode, options.reuse_slots)
    except (OSError, ValueError, KeyError, TrialFailure, subprocess.SubprocessError):
        sys.exit("FAIL: pressure diagnostic rejected")
