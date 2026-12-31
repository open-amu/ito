"""Validate bounded B02 and B03 reports without retaining any process output."""

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path

MODES = ("fake", "real", "retained", "trimmed")
DEADLINE_NS = 1_000_000_000
RAW = ("lag_ns", "pause", "accepted_ns", "applied_ns", "notified_ns", "outcome")
FIELDS = set(RAW) | {
    "stop_ns", "records", "active", "offered", "accepted", "completed", "rejected", "timeouts",
    "cancelled", "arrival_ns", "admission_deadline_ns", "events", "slow_events", "admission_pass",
    "changes", "progress_updates", "statuses", "batch_peak", "rebuilt", "pause_ns", "catchup_ns",
    "smoke", "ipc",
} | {f"{group}_p{rank}_ns" for group in ("accepted", "paused", "resumed", "notified", "stop")
     for rank in (50, 95, 99)}


def percentiles(group, numbers):
    """Nearest rank. With fewer than 1,000 observations p99 has no result."""
    values = sorted(number for number in numbers if number > 0)
    return {f"{group}_p{rank}_ns": values[(rank * len(values) + 99) // 100 - 1]
            for rank in (50, 95, 99) if values and (rank < 99 or len(values) >= 1000)}


def check(condition):
    if not condition:
        raise ValueError("invalid control evidence")


def download_slots():
    path = Path(__file__).resolve().parents[3] / "limits/bt_session_slots.inc"
    active = int(path.read_text(encoding="ascii"))
    check(1 <= active <= 255)
    return active


def line(source, tag, count):
    fields = source.readline(160).split(b" ")
    check(len(fields) == count + 1 and fields[0] == tag and fields[-1].endswith(b"\n"))
    fields[-1] = fields[-1][:-1]
    check(all(0 < len(value) <= 15 and value.isdigit() for value in fields[1:]))
    return tuple(map(int, fields[1:]))


def motion(source, mode, smoke):
    """Outcome codes are 0 accepted on time, 1 rejected and 2 timed out.

    Zero latency is reserved for missing measurements. A late but applied
    command still has a receipt, readback and notification.
    """
    active = 100 if mode == "fake" else download_slots()
    offered = 200 if smoke else 60000
    raw = {key: [] for key in RAW}
    next_pause = [1] * active
    for index in range(offered):
        ordinal, *values = line(source, b"motion", 7)
        check(ordinal == index)
        lag, pause, accepted, applied, notified, outcome = values
        check(outcome in (0, 1, 2))
        if accepted:
            slot = index % active
            check(accepted >= lag and applied >= accepted and notified >= lag and notified > 0)
            check(outcome == (2 if accepted >= DEADLINE_NS else 0) and pause == next_pause[slot])
            next_pause[slot] ^= 1
        else:
            check(not (pause or applied or notified) and (outcome == 1 or outcome == 2 and lag >= DEADLINE_NS))
        for key, value in zip(RAW, values):
            raw[key].append(value)
    stops = [line(source, b"stop", 1)[0] for _ in range(active)]
    check(min(stops) > 0)
    total, bound, count, events, slow = line(source, b"complete", 5)
    check((total, bound, count) == (active if smoke else 10000, active, offered))
    accepted = sum(n > 0 for n in raw["accepted_ns"])
    check(events == 2 * accepted and slow == events // 10)
    result = dict(raw, records=total, active=active, offered=offered, stop_ns=stops,
                  accepted=accepted, completed=accepted, rejected=raw["outcome"].count(1),
                  timeouts=raw["outcome"].count(2), cancelled=0,
                  admission_deadline_ns=DEADLINE_NS, events=events, slow_events=slow)
    result.update(percentiles("accepted", raw["accepted_ns"]))
    result.update(percentiles("notified", raw["notified_ns"]))
    result.update(percentiles("stop", stops))
    for phase, bit in (("paused", 1), ("resumed", 0)):
        result.update(percentiles(phase, (time for time, pause in zip(raw["applied_ns"], raw["pause"])
                                          if bit == pause)))
    if not smoke:
        result["admission_pass"] = int(result.get("accepted_p99_ns", DEADLINE_NS) <= 100_000_000
                                       and 1000 * (result["rejected"] + result["timeouts"]) < offered)
    return result


def watch(source, mode, smoke):
    expected = 200 if smoke else 6000
    accepted = []
    for index in range(expected):
        ordinal, elapsed = line(source, b"change", 2)
        check(ordinal == index and elapsed > 0)
        accepted.append(elapsed)
    changes, updates, statuses, peak, rebuilt, paused, resumed = line(source, b"watch", 7)
    check((changes, updates) == (expected, 5 * expected))
    check(paused >= expected * 10_000_000 and resumed > 0)
    check((statuses, peak, rebuilt) == ((0, 0, 1) if mode == "trimmed" else (64, 128, 0)))
    return dict(changes=changes, progress_updates=updates, statuses=statuses, batch_peak=peak,
                rebuilt=rebuilt, pause_ns=paused, catchup_ns=resumed, accepted_ns=accepted,
                **percentiles("accepted", accepted))


def parse(source, mode, smoke):
    check(mode in MODES)
    result = (motion if mode in ("fake", "real") else watch)(source, mode, smoke)
    check(not source.read(1))
    return dict(result, smoke=int(smoke), ipc=0, arrival_ns=10_000_000)


def execute(binary: Path, mode: str, smoke: bool = False):
    """Temporary output and every fixture use the supervisor's TMPDIR."""
    check(mode in MODES)
    args = [binary.resolve(strict=True), "--mode", mode]
    if smoke:
        args.append("--smoke")
    with tempfile.TemporaryFile() as records:
        subprocess.run(args, stdin=subprocess.DEVNULL, stdout=records, stderr=subprocess.DEVNULL,
                       check=True, timeout=120 if smoke else 1200)
        records.seek(0)
        return parse(records, mode, smoke)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--mode", choices=MODES, required=True)
    parser.add_argument("--smoke", action="store_true")
    options = parser.parse_args()
    try:
        print(json.dumps(execute(options.binary, options.mode, options.smoke)))
    except (OSError, ValueError, subprocess.SubprocessError):
        sys.exit("FAIL: incomplete control evidence")
