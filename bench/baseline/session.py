"""Run one named workload on matched executables, only after both paths have built."""

from contextlib import contextmanager, ExitStack
import os
import subprocess

from bench.baseline import assessment, cache, participants, preflight, report, rounds, rusage

CHECK_FIELDS = {"valid", "probe_failed", "power", "thermal", "awake", "updates", "backup",
                "indexing", "background", "space", "external_cpu", "external_processes",
                "available_bytes", "setup", "before", "after", "recovery"}
RAW = {"observations", "sequence", "round", "result", "bare", "managed", "reference",
       "ceiling", "chunk", "window"}


def _scope(group, participant):
    if participant != "reference":
        return participant
    return "window" if group.chunk else "managed"


def launch(program, group, participant, directory, fixtures, *, prepared=None):
    mode = _scope(group, participant)
    if group.bench == "throughput":
        if participant == "ceiling":
            group = group.source_probe()
        return participants.transfer(program, group, mode, directory, fixtures, group.seconds, cache.prepare)
    if group.bench == "contention":
        from bench.network.contention.check import execute, FIELDS
        meter = rusage.Meter()
        os.environ["ITO_LT_SEED"] = str(program.get("probe_throughput"))
        data = execute(program.get("network_contention"), group.mode, group.pump,
                       smoke=group.smoke, piece_bytes=group.width, seconds=group.seconds,
                       fixtures=fixtures, checkpoint=meter.observe, reap=meter.reap)
        data.update(meter.metrics(data["warmup"], data["seconds"]))
        return data, FIELDS | participants.RESOURCES
    if group.bench == "playback":
        return participants.playback(program, group, mode, directory, cache.prepare)
    return participants.single(program, group, prepared=prepared)


def run(group, programs, destination, fixtures, limit, guard_pid, peak, *, host=preflight.VOLUME):
    """Interleave complete pairs. No files from a trial are retained after it exits."""
    paths = group.paths(len(programs) == 2)
    fields = set(RAW)
    cost = group.peak(peak)

    def check(phase):
        limit.check(rusage.device_written(), reserve=cost * len(paths) if phase == "before" else 0)
        result = preflight.inspect(os.getpid(), guard_pid, cost)
        destination.write("checks.jsonl", {group.name: {phase: result}},
                          CHECK_FIELDS | {group.name})
        return result["valid"] or group.smoke

    def trial(participant, **resources):
        program = programs[-1] if participant == "reference" else programs[0]
        try:
            with participants.workspace(host) as directory:
                data, names = launch(program, group, participant, directory, fixtures, **resources)
                report.numeric(data, names)
                fields.update(names)
                return data
        except (OSError, subprocess.SubprocessError) as error:
            raise rounds.TrialFailure("process") from error
        except (KeyError, ValueError, AssertionError) as error:
            raise rounds.TrialFailure("integrity") from error

    def save(row):
        destination.write("samples.jsonl", {group.name: row}, fields | {group.name})

    @contextmanager
    def prepare_disk():
        from bench.network.isolation.check import prepared_image
        limit.check(rusage.device_written(), reserve=cost * len(paths))
        with ExitStack() as stack:
            images = {path: stack.enter_context(prepared_image(host)) for path in paths}
            yield lambda path: trial(path, prepared=images[path])
        limit.check(rusage.device_written())

    prepare = prepare_disk if group.bench == "isolation" and group.mode == "disk" else None
    ceiling = None
    if group.bench == "throughput" and group.name != "calibration":
        result = rounds.collect(("ceiling",), trial, check, save,
                                lambda rows: rows[0]["ceiling"], initial=1, diagnostic=group.smoke)
        ceiling = result["goodput"]
    single = len(paths) == 1 or group.name == "calibration" or group.smoke
    def validate(row):
        if group.name == "calibration":
            assessment.calibration_result([row])
        if group.bench == "contention" and not group.smoke:
            # Retain the entire timeline, including the expensive sample.
            # Lack of traffic is diagnostic and never earns a replacement.
            if not all(trial["sampling_ok"] for trial in row.values()):
                raise rounds.TrialFailure("sampling")
    return rounds.collect(paths, trial, check, save,
                          lambda rows: assessment.assess(group, rows, ceiling),
                          initial=1 if single else 5, validate=validate, prepare=prepare,
                          diagnostic=group.smoke)
