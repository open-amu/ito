"""Apply the same elapsed-time and first-acceptance rules to both participants."""

from bench.baseline.budget import GIB, RATE_LIMIT
from bench.baseline.rounds import TrialFailure

NS = 1_000_000_000


def measure(timeline, start, stop):
    if not 0 <= start < stop < len(timeline):
        raise TrialFailure("integrity")
    stamps = timeline[start:stop+1]
    elapsed = stamps[-1]["elapsed_ns"] - stamps[0]["elapsed_ns"]
    accepted = stamps[-1]["accepted_bytes"] - stamps[0]["accepted_bytes"]
    if (accepted <= 0 or elapsed <= 0
            or any(a["elapsed_ns"] >= b["elapsed_ns"] or a["accepted_bytes"] > b["accepted_bytes"]
                   or b["second"] != a["second"] + 1 for a, b in zip(stamps, stamps[1:]))):
        raise TrialFailure("integrity")
    cost = sum(item["sample_ns"] for item in stamps)
    if cost * 100 > elapsed:
        raise TrialFailure("sampling")
    return {"accepted": accepted, "duration_ns": elapsed, "goodput": accepted * NS / elapsed,
            "sample_fraction": cost / elapsed}


def duration(free, peak):
    if peak <= 0:
        raise TrialFailure("integrity")
    return min(600, int(free / (2 * peak)))


def verdict(short_a, long_a, short_b, long_b):
    stable = all(97 * long <= short * 100 <= 103 * long
                 for short, long in ((short_a, long_a), (short_b, long_b)))
    gap = abs(short_b / short_a - long_b / long_a)
    return {"short": stable and gap <= 0.02 + 1e-12, "ratio_gap": gap}


def limited(speed, ceiling, target=RATE_LIMIT):
    return speed > 0.8 * min(ceiling, target)


def rates(record):
    gib = record["accepted"] / GIB
    return {"cpu_per_gib": record["cpu_ns"] / NS / gib,
            "write_amplification": record["disk_bytes"] / record["accepted"]}
