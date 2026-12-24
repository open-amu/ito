"""Turn heterogeneous trials into aligned, numeric series without dropping rounds."""

from math import isfinite
from statistics import median

from bench.baseline import calibration, stats

CORE = ("goodput", "cpu_per_gib", "write_amplification", "rss")
PLAYBACK = ("starts", "seeks", "tickets", "tails")
CONTROL = ("accepted", "paused", "resumed", "notified", "stop")
CONTENTION = {"playback": ("playback",), "controls": ("acceptance", "pause")}
DURATIONS = {
    "isolation": ("accepted_ns", "stopped_ns", "victim_accepted_ns", "victim_stopped_ns"),
    "control": ("catchup_ns",),
    "contention": ("stop_ns",),
    "recheck": ("remove_to_stop_ns", "remove_to_close_ns", "recheck_ns"),
    "seeding": ("restart_ns", "recheck_ns"),
}
# These names are part of the archive whitelist. Never derive them from child output.
PERCENTILES = {f"{name}_{rank}": rank for name in PLAYBACK for rank in ("p95", "p99")}
PERCENTILES.update({f"{name}_{rank}_ns": rank for rank in ("p95", "p99")
                    for name in (*CONTROL, "playback", "acceptance", "pause")})
FIELDS = set(CORE) | set(PERCENTILES) | set().union(*DURATIONS.values())


def _contention(trial):
    """Extract timed traffic only. The first accepted bytes in warmup do not count."""
    values = {}
    if trial["valid"] and "timeline" in trial:
        sample = calibration.measure(trial["timeline"], trial["warmup"], trial["seconds"])
        values["goodput"] = sample["goodput"]
        values.update(calibration.rates({**sample, "cpu_ns": trial["cpu_ns"],
                                         "disk_bytes": trial["disk_bytes"]}))
    for lane, names in CONTENTION.items():
        for name in names:
            delays = trial.get(lane, {}).get(f"{name}_ns", {})
            for rank, minimum in (("p95", 1), ("p99", 1000)):
                if delays.get("count", 0) >= minimum:
                    values[f"{name}_{rank}_ns"] = delays[rank]
    return values


def _metrics(group, trial):
    values = {key: trial[key] for key in (*CORE, *PERCENTILES, *DURATIONS.get(group.bench, ()))
              if key in trial}
    if group.bench == "contention":
        values.update(_contention(trial))
    for value in values.values():
        if type(value) not in (int, float) or not isfinite(value) or value < 0:
            raise ValueError("invalid benchmark value")
    return values


def columns(group, rows):
    """Preserve the index of every absent observation, including late missing p99s."""
    paths = group.paths("reference" in rows[0])
    if any(set(row) != set(paths) for row in rows):
        raise ValueError("incomplete group")
    trials = {path: [_metrics(group, row[path]) for row in rows] for path in paths}
    keys = set(CORE) if group.bench in ("throughput", "contention") else set()
    for samples in trials.values():
        for sample in samples:
            keys.update(sample)
    return {path: {key: [sample.get(key) for sample in samples] for key in sorted(keys)}
            for path, samples in trials.items()}


def summarize(values):
    """Zero writes are evidence. A missing value invalidates a distribution."""
    present = len(values) - values.count(None)
    result = {"samples": present, "available": present == len(values), "zeros": values.count(0)}
    if not result["available"]:
        return result
    if not result["zeros"]:
        return {**result, **stats.dispersion(values)}
    middle = median(values)
    mad = median(abs(x - middle) for x in values)
    if middle:
        result["relative_mad"] = mad / middle
    return {**result, "median": middle, "mad": mad}


def distributions(paths):
    return {path: {key: summarize(values) for key, values in columns.items()}
            for path, columns in paths.items()}


def compare(paths, base, candidate, field, decision):
    """Neither a partial pair nor a zero denominator can establish a gain."""
    left = paths[base].get(field, ())
    right = paths[candidate].get(field, ())
    if not left or not right or not all(left) or not all(right):
        return {"decision": "unavailable"}
    return stats.compare(left, right, decision)


def regressions(paths, candidate):
    if "reference" not in paths:
        return {}
    results = {}
    for field, column in paths[candidate].items():
        if not any(value is not None for value in column + paths["reference"][field]):
            continue
        metric = field if field in CORE else PERCENTILES.get(field, "p95")
        results[field] = compare(paths, "reference", candidate, field, metric)
    return results
