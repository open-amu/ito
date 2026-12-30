"""Report only whole interleaved groups after host, peer and file verification."""

from itertools import permutations
from statistics import median

from check import require
from paced import BLOCK, BLOCKS, GAP_NS, LENGTH, MAX_CANCELS

PIECES = (256 << 10, 1 << 20, 4 << 20)
ARMS = ("control", "linear", "seek")
BUFFER = 256 << 10
SEEKS = {4: 16 << 20, 8: 4 << 20, 12: 28 << 20}
LIMIT_NS = 45_000_000_000


def matrix():
    for group, order in enumerate(permutations(ARMS), 1):
        for size in PIECES:
            for arm in order:
                yield size, group, arm


def number(field):
    require(len(field) <= 20 and field.isdigit(), "invalid counter")
    return int(field)


def parse(line, arm, sent):
    fields = line.split()
    count = 0 if arm == "control" else 24
    require(arm in ARMS and len(fields) == 3 + count and fields[0] == b"verified",
            "unexpected managed report")
    completion, received = map(number, fields[1:3])
    require(BLOCKS * GAP_NS <= completion < LIMIT_NS, "impossible completion")
    require(received == sent and LENGTH <= sent <= LENGTH * (1 + MAX_CANCELS)
            and sent % BLOCK == 0, "inconsistent payload")
    require(arm != "control" or sent == LENGTH, "duplicate control payload")
    reads = []
    offset = earliest = 0
    for index, item in enumerate(fields[3:]):
        parts = item.split(b",")
        require(len(parts) == 3, "incomplete read")
        actual, at, wait = map(number, parts)
        seek = arm == "seek" and index in SEEKS
        if seek:
            offset = SEEKS[index]
        require(actual == offset and offset + BUFFER <= LENGTH, "wrong read position")
        require(wait > 0 and at >= earliest and at + wait < LIMIT_NS, "wrong playback clock")
        require(index != 0 or at < GAP_NS, "first call started after the first send opportunity")
        reads.append(dict(offset=offset, at_ns=at, wait_ns=wait, seek=seek))
        offset += BUFFER
        earliest = at + wait + 100_000_000
    return dict(completion_ns=completion, received_bytes=received,
                duplicate_bytes=received - LENGTH, reads=reads)


def percentiles(values):
    ordered = sorted(values)
    return [ordered[(len(ordered) * p - 1) // 100] for p in (50, 95)]


def report(rows, controls):
    require(all(row["group"] == ref["group"] for row, ref in zip(rows, controls, strict=True)),
            "wrong download control")
    result = dict(
        piece_bytes=rows[0]["piece_bytes"], arm=rows[0]["arm"],
        completion_ns=percentiles(row["completion_ns"] for row in rows),
        have_ns=percentiles(row["have_ns"] for row in rows),
        have_ratios=[row["have_ns"] / ref["have_ns"] for row, ref in zip(rows, controls)],
        cpu_s_gib=median(row["cpu_ns"] * (1 << 30) / LENGTH / 1e9 for row in rows),
        disk_bytes_gib=median(row["disk_bytes"] * (1 << 30) / LENGTH for row in rows),
        ratios=[row["completion_ns"] / ref["completion_ns"] for row, ref in zip(rows, controls)],
        extra_bytes=[row["duplicate_bytes"] - ref["duplicate_bytes"] for row, ref in zip(rows, controls)])
    if result["arm"] != "control":
        result["first_ns"] = percentiles(row["reads"][0]["wait_ns"] for row in rows)
        later = [sample for row in rows for sample in row["reads"][1:]]
        result["sequential_ns"] = percentiles(sample["wait_ns"] for sample in later if not sample["seek"])
        if result["arm"] == "seek":
            result["seek_ns"] = percentiles(sample["wait_ns"] for sample in later if sample["seek"])
    return result


def summary(samples):
    require([(r["piece_bytes"], r["group"], r["arm"]) for r in samples] == list(matrix()),
            "unbalanced playback groups")
    require(all(row["valid"] and row["cpu_ns"] > 0 and row["disk_bytes"] >= 0 for row in samples),
            "unverified sample")
    results = []
    for size in PIECES:
        arms = {arm: [r for r in samples if r["piece_bytes"] == size and r["arm"] == arm]
                for arm in ARMS}
        results.extend(report(rows, arms["control"]) for rows in arms.values())
    return results
