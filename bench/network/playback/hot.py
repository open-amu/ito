"""One fixed v1 hot comparison. Only environment failures can replace a pair."""

from datetime import datetime, timezone
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from bench.baseline import assessment, budget, groups, participants, rounds, rusage, series, stats
from bench.network.throughput import residency
from . import hot_host, hot_media
from .baseline import trial
from .hot_writes import LIMIT, Writes


def save(path, data):
    with path.open("x") as file:
        json.dump(data, file, allow_nan=False)
        file.write("\n")


def arm(out, media, width, mode, writes):
    meter = rusage.Meter()
    pages = {}
    length = hot_media.PIECES * width
    writes.reserve(length)

    def prepare(path):
        if path.samefile(media) or path.stat().st_size != length:
            raise ValueError("expected an independent download")
        pages.update(residency.prepare(path, "hot"))

    cycles = hot_media.CYCLES
    with participants.workspace(out) as directory:
        os.link(media, directory / "media.bin")
        data = trial(directory, width, "v1", mode, rounds=cycles, prepare=prepare,
                     observe=meter.observe, reap=meter.reap, hot=writes)
    data.update(meter.metrics(0, 1), **pages)
    if mode == "managed" and (data["drains"] != cycles or data["bytes_after_revoke"]
                              or data["collections"] < 5 * cycles):
        raise ValueError("incomplete cancellation or collection")
    if data["sample_bytes"] != 5 * cycles * 4096 or data["wrong_bytes"] or data["stale_wakeups"]:
        raise ValueError("invalid delivered bytes")
    for name in ("starts", "seeks", "tickets", "tails"):
        for rank, value in stats.latency(data[name + "_ns"]).items():
            data[f"{name}_{rank}"] = value
    return data


def compare(width, rows):
    if len(rows) != hot_media.PAIRS[width]:
        raise ValueError("missing valid playback pairs")
    group = groups.GROUPS[f"play-v1-{width // 1024}k-hot"]
    result = assessment.assess(group, rows)["baseline"]
    for item in result.values():
        if width == 16384:
            item["decision"] = "observed"
        elif item["decision"] == "extend":
            item["decision"] = "undecided"
        item["delta_us"] = (item["candidate"]["median"] - item["reference"]["median"]) / 1000
    return result


def measure(out, media, width, inspect, writes):
    name = f"{width // 1024}k"
    sequence = 0

    def gate(phase):
        nonlocal sequence
        if phase == "before":
            sequence += 1
            writes.reserve(2 * hot_media.PIECES * width)
        return inspect(name, phase)

    def launch(mode):
        data = arm(out, media, width, mode, writes)
        save(out / f"{name}-{sequence}-{mode}.json", data)
        return {key: data[key] for key in ("starts_p95", "seeks_p95")}

    def record(sample):
        save(out / f"{name}-{sequence}-pair.json", sample)
        print(name, sequence, sample["result"], flush=True)

    return rounds.collect(("bare", "managed"), launch, gate, record, lambda rows: compare(width, rows),
                          initial=hot_media.PAIRS[width], fixed=True)


def run(out, host, device, prior_mib):
    inventory = dict(commit=hot_host.checkout(), inputs_clean=True, **hot_host.artifacts())
    prior = f" --prior-mib {prior_mib}" if prior_mib else ""
    plan = dict(schema=1, utc=datetime.now(timezone.utc).isoformat(), device=device,
                build=inventory, pairs=hot_media.PAIRS, cycles=hot_media.CYCLES,
                pieces=hot_media.PIECES, media_and_metainfo_sha256=hot_media.PINS,
                command="./tools/check.sh network playback --hot-v1 run" + prior,
                prior_mib=prior_mib,
                max_replacements=2, process_limit_bytes=LIMIT, **hot_media.forecast())
    save(out / "plan.json", plan)
    writes = Writes(prior_mib=prior_mib)
    results = {}

    def inspect(group, phase):
        checks = host.inspect()
        with (out / "environment.jsonl").open("a") as file:
            file.write(json.dumps(dict(group=group, phase=phase, **checks), allow_nan=False) + "\n")
        return checks["valid"]

    try:
        with writes.watch(), tempfile.TemporaryDirectory(dir=out) as private:
            if not inspect("session", "admission"):
                rounds.recover(lambda phase: inspect("session", phase))
            for width in hot_media.PAIRS:
                media = Path(private) / str(width)
                writes.prepare(hot_media.PIECES * width)
                hot_media.create(media, width)
                results[str(width)] = measure(out, media, width, inspect, writes)
        if hot_host.checkout() != inventory["commit"]:
            raise ValueError("benchmark checkout changed")
    finally:
        save(out / "writes.json", writes.record())
    save(out / "summary.json", dict(results=results, device_bytes=host.device_bytes()))
    print(json.dumps(results), flush=True)


def main(step, prior_mib=0):
    if step == "prepare":
        if sys.platform == "darwin":
            hot_host.artifacts()
        print("Playback build verified", flush=True)
        return
    # Registering a managed reader takes shared locks on all ancestors.
    # Keep the series lock and the private media directory as siblings.
    base = Path.cwd() / "target"
    with series.exclusive(base / "baseline"), series.awake() as guard:
        device = hot_host.machine()
        if step in ("preflight", "admit"):
            Writes(prior_mib=prior_mib).reserve(hot_media.forecast()["max_payload_bytes"])
            with tempfile.TemporaryDirectory(suffix=".noindex", dir=base) as private:
                host = hot_host.Host(Path(private), guard)
                if step == "admit":
                    hot_host.checkout()
                    hot_host.admit(host.inspect)
                    return
                checks = host.inspect()
                print(json.dumps(dict(checks=checks, device=device, **hot_media.forecast())), flush=True)
                if not checks["valid"]:
                    raise ValueError("playback preflight")
            return
        if step != "run":
            raise ValueError("unknown hot comparison")
        out = Path(tempfile.mkdtemp(prefix="hot-v1-", suffix=".noindex", dir=base))
        print(out.relative_to(Path.cwd()), flush=True)
        try:
            run(out, hot_host.Host(out, guard), device, prior_mib)
        except BaseException as error:
            save(out / "failed.json", dict(error=type(error).__name__))
            raise


if __name__ == "__main__":
    try:
        main(sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 0)
    except (KeyError, OSError, ValueError, budget.Exhausted, rounds.Invalid,
            rounds.TrialFailure, subprocess.SubprocessError) as error:
        sys.exit(f"FAIL: hot playback {type(error).__name__}")
