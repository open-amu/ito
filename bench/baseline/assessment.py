"""Separate within-build baselines from between-build regressions on the same rounds."""

from bench.baseline import aggregates, calibration, stats

COMPARISON = {"reference", "candidate", "ratio", "pairs", "paired_median", "interval",
              "low", "high", "coverage", "decision", "noisy", "median", "mad", "relative_mad"}
SUMMARY = COMPARISON | aggregates.FIELDS | {
    "extend", "samples", "available", "zeros", "result", "paths", "managed", "bare",
    "chunk", "window", "baseline", "ratios", "baseline_decision", "reference_decision",
    "short", "ratio_gap", "long_seconds", "short_rate", "long_rate", "short_ratio",
    "long_ratio", "within_tolerance", "source_ceiling", "target_ceiling", "peak",
}


def calibration_result(rows):
    """Use the same long interval on both time lines, even if capacity differs."""
    pair, = rows
    duration = min(600, *(len(pair[path]["timeline"]) - 61 for path in ("bare", "managed")))
    if duration < 300:
        return {"decision": "diagnostic", "long_seconds": max(0, duration)}
    paths = {}
    for name in ("bare", "managed"):
        timeline = pair[name]["timeline"]
        short = calibration.measure(timeline, 15, 75)["goodput"]
        long = calibration.measure(timeline, 60, 60 + duration)["goodput"]
        paths[name] = {"short_rate": short, "long_rate": long, "ratio": short / long,
                       "within_tolerance": 97 * long <= short * 100 <= 103 * long}
    bare, managed = paths["bare"], paths["managed"]
    rates = [path[key] for path in (bare, managed) for key in ("short_rate", "long_rate")]
    return {"decision": "observed", "long_seconds": duration, "peak": max(rates), "paths": paths,
            "short_ratio": managed["short_rate"] / bare["short_rate"],
            "long_ratio": managed["long_rate"] / bare["long_rate"],
            **calibration.verdict(*rates)}


def _play(paths, field):
    # The upper limit is the sole acceptance criterion against the bare player.
    # Against an older build, improvements have a separate symmetric threshold.
    ratio = aggregates.compare(paths, "bare", "managed", field, "p95")
    if "interval" not in ratio:
        return ratio
    low, high = ratio["interval"]["low"], ratio["interval"]["high"]
    bound = stats.REGRESSION["p95"]
    more = len(ratio["pairs"]) + 2 <= stats.MAX_ROUNDS
    if low <= bound <= high:
        ratio["decision"] = "extend" if more else "undecided"
    elif ratio["noisy"] and more:
        ratio["decision"] = "extend"
    else:
        ratio["decision"] = "pass" if ratio["ratio"] <= bound and high < bound else "fail"
    return ratio


def _baseline(group, paths):
    if group.bench == "throughput":
        return {key: aggregates.compare(paths, "bare", "managed", key,
                                        "loopback" if key == "goodput" else "wan")
                for key in aggregates.CORE}
    if group.bench == "playback":
        if group.chunk:
            return {key: aggregates.compare(paths, "chunk", "window", key, "wan")
                    for key in ("tickets_p95", "tails_p95")}
        return {key: _play(paths, key) for key in ("starts_p95", "seeks_p95")}
    return {}


def _priority(decisions):
    order = ("source_limited", "extend", "fail", "regression", "undecided", "diagnostic",
             "unavailable", "pass", "stable", "improvement")
    return next((value for value in order if value in decisions), "observed")


def _acceptance(group, rows, comparisons):
    # Missing ancillary ratios (e.g. no disk writes while seeding) cannot
    # change throughput eligibility. Keep them in the report for inspection.
    decisions = {result["decision"] for field, result in comparisons.items()
                 if not (group.bench == "throughput" and field != "goodput"
                         and result["decision"] == "unavailable")}
    if group.bench == "control" and group.mode in ("fake", "real"):
        decisions.add("pass" if all(row["managed"]["admission_pass"] for row in rows) else "fail")
    if group.bench == "seeding":
        decisions.add("diagnostic" if group.hours == 2 else
                      "pass" if all(r["managed"]["stable"] for r in rows) else "fail")
    if group.bench == "contention" and not all(item["valid"] for row in rows for item in row.values()):
        decisions.add("diagnostic")
    return _priority(decisions)


def assess(group, rows, ceiling=None):
    if group.smoke:
        return {"decision": "diagnostic", "samples": len(rows)}
    if group.name == "calibration":
        return calibration_result(rows)
    paths = aggregates.columns(group, rows)
    summary = {"samples": len(rows), "paths": aggregates.distributions(paths)}
    if group.bench == "contention":
        # Version one could queue multiple owner jobs per sample. Preserve
        # both distributions without attributing that difference to a build.
        protocols = {trial.get("sampling_protocol", 1) for row in rows for trial in row.values()}
        if len(protocols) != 1:
            return {**summary, "decision": "diagnostic"}
    baseline = _baseline(group, paths)
    acceptance = _acceptance(group, rows, baseline)
    limited = set()
    if group.bench == "throughput":
        target = group.target_ceiling
        speeds = (speed for path in paths.values() for speed in path["goodput"] if speed is not None)
        summary.update(source_ceiling=ceiling, target_ceiling=target, peak=max(speeds, default=0))
        for name, distribution in summary["paths"].items():
            speed = distribution["goodput"]
            if speed["available"] and calibration.limited(speed["median"], ceiling, target):
                limited.add(name)
        if limited.intersection(("bare", "managed")):
            acceptance = "source_limited"
    ratios = aggregates.regressions(paths, "window" if group.chunk else "managed")
    decision = acceptance
    if "reference" in paths:
        reference = _priority({item["decision"] for item in ratios.values()})
        if limited.intersection(("managed", "reference")):
            reference = "source_limited"
        summary["reference_decision"] = reference
        decision = _priority({acceptance, reference})
    return {**summary, "baseline": baseline, "baseline_decision": acceptance,
            "ratios": ratios, "decision": decision, "extend": decision == "extend"}
