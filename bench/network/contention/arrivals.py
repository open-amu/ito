"""Retain every offered deadline, even if the bounded lane was already full."""

from bench.baseline.stats import latency
from bench.network.throughput.channel import counters
from bench.network.throughput.fixtures import check

COLUMNS = ("ordinal", "lag_ns", "outcome", "accepted_ns", "elapsed_ns", "pause")
FIELDS = frozenset((*COLUMNS, "arrivals", "warmup_offered", "offered", "completed", "rejected", "timeouts",
                    "cancelled", "missing", "acceptance_ns", "pause_ns", "playback_ns",
                    "p50", "p95", "p99", "count", "rate"))


def distribution(values):
    """Ranks use completed observations of this phase, excluding all warmup offers."""
    samples = list(values)
    return dict(count=len(samples), **latency(samples)) if samples else dict(count=0)


def collect(path, seconds, controls, warmup=0):
    check(0 <= warmup < seconds)
    rate = 100 if controls else 4
    offered = seconds * rate
    check(not path.is_symlink() and path.is_file() and path.stat().st_size <= offered * 128)
    rows = []
    pause = True
    with path.open(encoding="ascii") as source:
        for ordinal, line in enumerate(source):
            check(ordinal < offered and line.endswith("\n"))
            values = counters(line[:-1].split(" "), len(COLUMNS))
            index, lag, outcome, accepted, elapsed, paused = values
            check(index == ordinal and lag <= elapsed and outcome in range(3 if controls else 4))
            check(accepted <= elapsed and paused in (0, 1))
            if accepted:
                check(accepted >= lag and outcome == (2 if elapsed >= 10**9 else 0))
                check(paused == int(controls and pause))
                pause = not pause
            else:
                check(outcome != 0 and paused == 0)
            rows.append(dict(zip(COLUMNS, values)))
    check(len(rows) == offered)
    raw = rows
    rows = rows[rate * warmup:]
    counts = [sum(row["outcome"] == i for row in rows) for i in range(4)]
    result = dict(arrivals=raw, rate=rate, offered=len(rows), warmup_offered=rate * warmup,
                  completed=counts[0],
                  rejected=counts[1], timeouts=counts[2], missing=counts[3], cancelled=0)
    if controls:
        result["acceptance_ns"] = distribution(row["accepted_ns"] for row in rows if row["accepted_ns"])
        result["pause_ns"] = distribution(row["elapsed_ns"] for row in rows if row["pause"])
    else:
        result["playback_ns"] = distribution(row["elapsed_ns"] for row in rows if row["accepted_ns"])
    return result
