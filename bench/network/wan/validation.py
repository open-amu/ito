"""Only bounded numeric evidence from the declared profile crosses the VM boundary."""

import statistics

from . import playback
from .bundle import PROGRAMS
from .scenario import require
from ..throughput.channel import COUNTERS

LINK = {"vm", "smoke", "kernel", "seed", "delay_us", "jitter_us", "binary_digest",
        "rtt_us", "rate_kbps", "reverse_rate_kbps", "loss_ppm"}
DOWNLOAD = {"timeline", "source_count", "plaintext_peers", "length", "piece_bytes", "seed_passes",
            "write_lag_bytes", "upload_bytes", "cpu_ns", "source_cpu_ns", "logical_writes",
            "disk_writes", "peak_rss_bytes", "total_cpu_ns", "exiting_cpu_ns"}
SUMMARY = {"goodput_bytes_per_second", "accepted_bytes", "sample_ns", "elapsed_ns"}
POINT = {"second", "elapsed_ns", "accepted_bytes", "write_lag_bytes", "upload_bytes",
         "connected", "sample_ns"}
FAULT = {"first_piece": 16384, "recheck": 65536, "upload": 262144, "download": 196608, "revoke": 0}
RESTART = {phase + suffix for phase in FAULT for suffix in ("_bytes", "_us")}
FIELDS = LINK | playback.FIELDS | DOWNLOAD | SUMMARY | POINT | RESTART | set(COUNTERS) | {"batches"}


def numeric(value):
    return type(value) is int and 0 <= value < 2**64


def array(values, count):
    require(isinstance(values, list) and len(values) == count and all(map(numeric, values)))


def link(data, request):
    require(data["vm"] == 1 and data["smoke"] == int(request.smoke))
    require(data["seed"] in (0, 104729))
    array(data["kernel"], 3)
    require(len(data["binary_digest"]) == len(PROGRAMS))
    for digest in data["binary_digest"]:
        array(digest, 32)
        require(max(digest) < 256)
    observed = data["rtt_us"]
    require(28 <= len(observed) <= 32)
    array(observed, len(observed))
    ms = statistics.median(observed) / 1000
    profile = request.link
    require((data["delay_us"], data["jitter_us"]) == (profile.delay_ms * 1000, profile.jitter_ms * 1000))
    if profile.delay_ms:
        require(1.4 * profile.delay_ms <= ms < (100 if profile.delay_ms == 10 else 200))
    else:
        require(ms < 14)
    if profile.forward_mbit:
        require(3000 < data["rate_kbps"] < 15000)
    else:
        require(data["rate_kbps"] == data["seed"] == 0)
    require(0 < data["loss_ppm"] < 10000 if profile.loss_ppm else data["loss_ppm"] == 0)
    if profile.reverse_mbit != profile.forward_mbit:
        require(600 < data["reverse_rate_kbps"] < 3000)
    else:
        require(data["reverse_rate_kbps"] == 0)


def derive(data, request):
    """The VM records differences, not a pass/fail threshold."""
    require(isinstance(data, dict))
    if request.playback:
        require(all(numeric(data[key]) for key in LINK - {"kernel", "binary_digest", "rtt_us"}))
        link(data, request)
        return playback.validate(data, request, LINK, numeric, array)
    restart = request.mode == "restart"
    require(set(data) == LINK | (RESTART if restart else DOWNLOAD))
    arrays = {"kernel", "binary_digest", "rtt_us", "timeline"}
    require(all(numeric(value) for key, value in data.items() if key not in arrays))
    link(data, request)
    if restart:
        for phase, length in FAULT.items():
            require(data[phase + "_bytes"] == length and data[phase + "_us"] > 0)
        return data
    require(data["peak_rss_bytes"] > 0 and data["seed_passes"] == 0)
    total = data["total_cpu_ns"]
    require(total > 0 and (request.smoke or total >= data["cpu_ns"]))
    # Linux procfs rounds to scheduler ticks. A short diagnostic may be
    # smaller than a tick, but full windows must satisfy the B01 cross-check.
    require(request.smoke or abs(total - data["exiting_cpu_ns"]) * 100 <= 2 * total)
    require(data["length"] == request.length and data["piece_bytes"] == request.piece_bytes)
    require(data["source_count"] == data["plaintext_peers"] == request.peers)
    rows = data["timeline"]
    require(isinstance(rows, list) and len(rows) == request.seconds + 1)
    names = POINT | (set(COUNTERS) | {"batches"} if request.mode == "managed" else set())
    for second, row in enumerate(rows):
        require(isinstance(row, dict) and set(row) == names)
        require(all(numeric(value) for key, value in row.items() if key != "batches"))
        if "batches" in row:
            array(row["batches"], 65)
        require(row["second"] == second and row["connected"] <= request.peers)
        require(row["upload_bytes"] == 0 and row["accepted_bytes"] < request.length)
        if second:
            require(row["accepted_bytes"] >= rows[second-1]["accepted_bytes"])
            require(row["elapsed_ns"] > rows[second-1]["elapsed_ns"])
        else:
            require(row["accepted_bytes"] == row["elapsed_ns"] == 0)
    last, first = rows[-1], rows[request.warmup]
    require(data["upload_bytes"] == 0 and data["write_lag_bytes"] == last["write_lag_bytes"])
    elapsed = last["elapsed_ns"] - first["elapsed_ns"]
    accepted = last["accepted_bytes"] - first["accepted_bytes"]
    cost = sum(row["sample_ns"] for row in rows[request.warmup:])
    require(abs(elapsed - (request.seconds - request.warmup) * 10**9) <= 10**9)
    require(accepted > 0 and cost * 100 <= elapsed)
    return dict(data, goodput_bytes_per_second=accepted * 10**9 // elapsed, sample_ns=cost,
                accepted_bytes=accepted, elapsed_ns=elapsed)
