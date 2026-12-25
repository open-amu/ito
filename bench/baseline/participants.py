"""Each process tree runs once in a disposable working directory on the selected volume."""

from contextlib import contextmanager
import os
import shutil
from pathlib import Path
from types import SimpleNamespace
import tempfile

from bench.baseline import cache, calibration, rusage
from bench.baseline.calibration import measure, rates
from bench.baseline.rounds import TrialFailure
from bench.baseline.stats import latency

RESOURCES = {"cpu_ns", "disk_bytes", "logical_bytes", "footprint", "rss", "source_cpu_ns"}
WINDOW = cache.FIELDS | {"accepted", "duration_ns", "goodput", "sample_fraction",
                         "cpu_per_gib", "write_amplification"}
RECHECK = {"handles_before", "handles_active", "handles_after", "recheck_ns", "remove_to_stop_ns",
           "remove_to_close_ns", "retained_percent", "piece_bytes", "retained_bytes", "recovered"}


@contextmanager
def workspace(parent):
    """No concurrent trials. Restore Python's tempfile cache as well as TMPDIR."""
    previous = Path.cwd()
    variables = ("TMPDIR", "TMP", "TEMP", "ITO_LT_SEED", "ITO_LT_BENCH")
    environment = {key: os.environ.get(key) for key in variables}
    cached = tempfile.tempdir
    with tempfile.TemporaryDirectory(dir=parent, prefix="ito-round-") as scratch:
        path = Path(scratch).resolve()
        if path.stat().st_dev != parent.stat().st_dev:
            raise TrialFailure("environment")
        try:
            os.chdir(path)
            tempfile.tempdir = str(path)
            os.environ.update(TMPDIR=str(path), TMP=str(path), TEMP=str(path))
            yield path
        finally:
            os.chdir(previous)
            tempfile.tempdir = cached
            for key, value in environment.items():
                if value is None:
                    os.environ.pop(key, None)
                else:
                    os.environ[key] = value


def transfer(program, group, participant, directory, fixtures, stop, condition):
    from bench.network.throughput.window import FIELDS, measure as run
    meter = rusage.Meter()
    cutoff = stop
    free = shutil.disk_usage(directory).free
    def allow(samples):
        nonlocal cutoff
        second = len(samples) - 1
        if second == 75:
            speed = measure(samples, 15, 75)["goodput"]
            duration = calibration.duration(free, speed)
            cutoff = 60 + duration if duration >= 300 else 75
        if samples[-1]["accepted_bytes"] > free * 2 // 3:
            raise TrialFailure("environment")
        return second < cutoff

    result = run(native=program.get("probe_throughput"), managed=program.get("network_throughput"),
                 fixtures=fixtures, root=directory, mode=participant, piece_bytes=group.width,
                 peers=group.peers, direction=group.mode, cache=group.cache, length=group.length,
                 seconds=stop, checkpoint=meter.observe, prepare_cache=condition, reap=meter.reap,
                 seed_limits=group.seed_limits,
                 until=allow if group.name == "calibration" else None)
    records = result["timeline"]
    start = 0 if group.cache == "cold" else group.warmup
    end = len(records)-1
    if group.cache != "cold" and end != cutoff:
        raise TrialFailure("integrity")
    if group.name == "calibration":
        start = 15
    result.update(measure(records, start, end), **meter.metrics(start, end))
    result.update(rates(result))
    fields = FIELDS | RESOURCES | WINDOW
    if group.seed_limits is not None:
        fields |= {"download_limit_bytes_s", "upload_limit_bytes_s"}
    return result, fields


def playback(program, group, participant, directory, condition):
    from bench.network.playback.baseline import FIELDS, trial
    os.environ.update(ITO_LT_SEED=str(program.get("probe_playback")),
                      ITO_LT_BENCH=str(program.get("network_playback")))
    meter = rusage.Meter()
    residency = {}
    def warm(path):
        residency.update(condition(path, group.cache))
    result = trial(directory, group.width, group.mode, participant, group.chunk or 65536,
                   1 if group.chunk or group.smoke else 100, prepare=warm,
                   observe=meter.observe, reap=meter.reap)
    result.update(meter.metrics(0, 1), **residency)
    fields = set(FIELDS) | RESOURCES | WINDOW
    for name in ("starts", "seeks", "tickets", "tails"):
        durations = result.get(name + "_ns")
        if durations:
            for rank, duration in latency(durations).items():
                result[name + "_" + rank] = duration
                fields.add(name + "_" + rank)
    return result, fields


def recheck(program, group):
    from bench.network.recheck.check import execute
    # The session owns the process group directly, including on cancellation.
    args = SimpleNamespace(binary=program.get("network_recheck"), piece_bytes=group.width,
                           retained_percent=group.retain, advance=group.mode,
                           interrupt=group.interrupt or None)
    result = execute(args)
    if result.pop("interrupt", "") != group.interrupt:
        raise TrialFailure("integrity")
    result.update(piece_bytes=group.width, retained_percent=group.retain)
    if result.get("retained_bytes"):
        result["goodput"] = result["retained_bytes"] * 1e9 / result["recheck_ns"]
    return result, RECHECK | {"goodput"}


def single(program, group, *, prepared=None):
    if group.bench == "recheck":
        return recheck(program, group)
    if group.bench == "control":
        from bench.network.control.check import FIELDS, execute
        return execute(program.get("network_control"), group.mode, smoke=group.smoke), FIELDS
    os.environ["ITO_LT_SEED"] = str(program.get("probe_throughput"))
    if group.bench == "seeding":
        from bench.network.seeding.check import FIELDS, execute
        return execute(program.get("network_seeding"), group.records,
                       group.hours, smoke=group.smoke), FIELDS
    if group.bench == "isolation":
        from bench.network.isolation.check import FIELDS, execute
        if group.mode == "disk" and prepared is None:
            raise ValueError("missing prepared disk")
        return execute(program.get("network_isolation"), group.mode, smoke=group.smoke,
                       prepared=prepared), FIELDS
    raise ValueError("unknown workload")
