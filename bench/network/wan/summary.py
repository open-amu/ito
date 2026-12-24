"""Only paired shaped windows enter WAN comparisons. No speed threshold applies."""

from bench.baseline import aggregates
from bench.baseline.assessment import SUMMARY
from bench.baseline.session import CHECK_FIELDS as CHECKS

from . import check
from .scenario import GIB, require
from .validation import RESTART


FIELDS = check.FIELDS | SUMMARY | {
    "round", "sequence", "observations", "bare", "managed", "plain", "ceiling", "restart",
    "source_cpu_per_gib", "logical_amplification", "network_fraction",
    "plain_bytes_per_second", "ceiling_bytes_per_second",
}


def metrics(point):
    factor = GIB / point["accepted_bytes"] / 10**9
    return dict(goodput=point["goodput_bytes_per_second"],
                cpu_per_gib=point["cpu_ns"] * factor,
                source_cpu_per_gib=point["source_cpu_ns"] * factor,
                write_amplification=point["disk_writes"] / point["accepted_bytes"],
                logical_amplification=point["logical_writes"] / point["accepted_bytes"],
                rss=point["peak_rss_bytes"])


def summarize(groups, controls, smoke):
    plain = controls["plain"]["goodput_bytes_per_second"]
    ceiling = controls["ceiling"]["goodput_bytes_per_second"]
    require(plain > 0 and ceiling > 0)
    require(controls["plain"]["smoke"] == 1 and controls["ceiling"]["smoke"] == int(smoke))
    paths = {"bare": {}, "managed": {}}
    for pair in groups:
        require(pair.keys() == paths.keys())
        for name, point in pair.items():
            require(point["smoke"] == int(smoke))
            for key, value in metrics(point).items():
                paths[name].setdefault(key, []).append(value)
    result = dict(paths=aggregates.distributions(paths), samples=len(groups),
                  plain_bytes_per_second=plain, ceiling_bytes_per_second=ceiling)
    if "restart" in controls:
        result["restart"] = {key: controls["restart"][key] for key in RESTART}
    if smoke:
        require(len(groups) == 1)
        return dict(result, decision="diagnostic")
    comparisons = {key: aggregates.compare(paths, "bare", "managed", key, "wan")
                   for key in aggregates.CORE}
    transfer = comparisons["goodput"]
    native = transfer["reference"]["median"]
    # A shaped link can saturate by design. Only the unshaped source ceiling
    # determines whether the seeders supplied enough traffic for this test.
    decision = "observed"
    if native * 5 > plain * 4:
        decision = "source_limited"
    elif any(result["decision"] == "extend" for result in comparisons.values()):
        decision = "extend"
    return dict(result, baseline=comparisons, network_fraction=native / ceiling, decision=decision)
