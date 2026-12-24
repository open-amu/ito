"""Each participant runs in a fresh guest with the same immutable binary inventory."""

import os
import subprocess

from bench.baseline import budget, participants, preflight, rounds, series, stats

from . import check, provenance, summary
from .scenario import require


class Participants:
    def __init__(self, image, record, state):
        self.image = image
        self.digests = provenance.binary_digests(record)
        self.state = state

    def measure(self, kind):
        job = self.state.request._replace(mode=kind)
        if kind == "plain":
            # Only a disabled-disk receiver uses the unshaped control.
            job = job._replace(scenario="plain", mode="ceiling", smoke=True)
        if kind == "restart":
            job = job._replace(piece_bytes=16384, peers=1)
        self.state.observe(self.state.reserve)
        try:
            # Keep the Docker client's temporary output on the reference
            # volume. The guest has a private Linux volume and no host mounts.
            with participants.workspace(preflight.VOLUME):
                result = check.execute(self.image, *job)
            require(result["binary_digest"] == self.digests)
            return result
        except (OSError, subprocess.SubprocessError):
            raise rounds.TrialFailure("process") from None
        except (KeyError, ValueError):
            raise rounds.TrialFailure("integrity") from None
        finally:
            try:
                self.state.observe()
            finally:
                self.state.save()

    def controls(self):
        return ["plain", "ceiling"] + (["restart"] if self.state.request.scenario == "netem" else [])


def collect(clients, guard):
    state = clients.state

    def run(name, paths, decide, count):
        def write(row):
            state.output.write("samples.jsonl", {name: row}, summary.FIELDS | {name})

        def inspect(when):
            reserve = state.reserve * len(paths) if when == "before" else 0
            state.observe(reserve)
            checks = preflight.inspect(os.getpid(), guard, state.reserve)
            state.output.write("checks.jsonl", {name: {when: checks}}, summary.CHECKS | {name})
            return checks["valid"] or state.request.smoke

        return rounds.collect(paths, clients.measure, inspect, write, decide, initial=count,
                              diagnostic=state.request.smoke)

    if state.request.playback:
        # Link calibration runs before every stream. B01-specific disabled
        # disk controls would measure an unrelated data set and workload.
        smoke = state.request.smoke
        return run(state.group, ["bare", "managed"], lambda rows: summary.playback(rows, smoke),
                   1 if smoke else stats.MIN_ROUNDS)

    # A failed control invalidates the entire calibration attempt.
    controls = run(state.group + "-link", clients.controls(), lambda groups: groups[0], 1)

    def decide(groups):
        return summary.summarize(groups, controls, state.request.smoke)

    return run(state.group, ["bare", "managed"], decide, 1 if state.request.smoke else stats.MIN_ROUNDS)


def execute(clients, outside):
    state = clients.state
    result = "cancelled"
    outcome = None
    try:
        with series.awake() as guard, series.watch_writes(state.writes):
            outcome = collect(clients, guard)
        result = "diagnostic" if state.request.smoke else "complete"
    except budget.Exhausted:
        result = "budget"
        raise
    except rounds.Invalid as error:
        result = str(error)
        raise
    finally:
        try:
            state.observe()
        except budget.Exhausted:
            result = "budget"
            raise
        finally:
            state.save()
            state.finish(result, outcome)
            if outside is not None:
                name, digest = state.output.archive(outside)
                print(f"Archive {name} SHA-256 {digest}", flush=True)
    return outcome
