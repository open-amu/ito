"""Judge paired, verified work only. Diagnostics from a VM do not qualify a host."""

from statistics import median

TASKS = 8
LENGTH = 16 << 20
BLOCK = 1 << 14
GAP = BLOCK * 1_000_000_000 // (2 << 20)


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def verify_load(state, count, blocks):
    require(len(state) == 10 and state[:7] == [count, blocks, blocks, 0, 0, 0, 0],
            "unverified, denied or outstanding blocks")
    files, buffers, queue = state[7:]
    require(0 < files <= 128 and 0 < buffers <= 32 and 0 < queue <= 200, "unbounded seed resources")


def record(start, downloads, sources):
    require(len(downloads) == len(sources) == TASKS and start > 0, "incomplete downloads")
    first, seek = [], []
    for index, (file, peer) in enumerate(zip(downloads, sources)):
        require(index == file["index"] == peer["index"] and peer["payload_bytes"] == file["bytes"] == LENGTH
                and 0 <= peer["repeats"] <= peer["cancels"], "wrong source or receipt")
        require(start + GAP <= peer["first_ns"] <= peer["last_ns"] <= file["end_ns"]
                and peer["min_gap_ns"] >= GAP
                and peer["last_ns"] - peer["first_ns"] >= peer["min_gap_ns"] * (LENGTH // BLOCK - 1),
                "unpaced source")
        waits, pieces = file["wait_ns"], file["pieces"]
        require(len(waits) == len(pieces) == len(set(pieces)) == 4
                and min(waits) > 0 and sum(waits) <= file["end_ns"] - start
                and waits[0] >= peer["first_ns"] - start + 15 * GAP
                and min(pieces) >= 0 and max(pieces) < 64, "missing read or invalid playback window")
        first.append(waits[0])
        seek.extend(waits[1:])
    end = max(file["end_ns"] for file in downloads)
    require(max(peer["first_ns"] for peer in sources) < min(peer["last_ns"] for peer in sources),
            "no common download window")
    return dict(rate=TASKS * LENGTH * 1_000_000_000 / (end - start), first=first, seek=seek,
                cancels=sum(p["cancels"] for p in sources), repeats=sum(p["repeats"] for p in sources))


def p95(data):
    return sorted(data)[(95 * len(data) - 1) // 100]


def decide(pairs):
    require(len(pairs) == 10, "expected ten pairs")
    groups = {False: [], True: []}
    for i, pair in enumerate(pairs):
        require([arm["seeding"] for arm in pair] == [bool(i % 2), not i % 2], "unbalanced order")
        for arm in pair:
            require(len(arm["first"]) == TASKS and len(arm["seek"]) == 3 * TASKS
                    and min([arm["rate"], *arm["first"], *arm["seek"]]) > 0, "incomplete arm")
            groups[arm["seeding"]].append(arm)

    result = dict(passed=True)
    for metric in ("rate", "first", "seek"):
        samples, per_arm = [], []
        for group in groups.values():
            if metric == "rate":
                values = [row[metric] for row in group]
                per_arm.append(values)
            else:
                values = [delay for row in group for delay in row[metric]]
                per_arm.append([p95(row[metric]) for row in group])
            samples.append(dict(p50=median(values), p95=p95(values)))
        # Exact two-sided sign interval for the median of ten paired ratios.
        ratios = sorted(b / a for a, b in zip(*per_arm))
        lower, upper = ratios[1], ratios[-2]
        key = "p50" if metric == "rate" else "p95"
        pooled = samples[1][key] / samples[0][key]
        passed = min(pooled, lower) > 0.95 if metric == "rate" else max(pooled, upper) <= 1.10
        result[metric] = dict(off=samples[0], on=samples[1], median=median(ratios),
                              interval=[lower, upper], pooled=pooled, passed=passed)
        result["passed"] &= passed
    return result
