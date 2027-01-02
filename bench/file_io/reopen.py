"""Paired identity renewals on the managed disk path for small downloads."""

import hashlib
import json
from pathlib import Path
import shutil
from statistics import median
import subprocess
import sys
import tempfile

from bench.baseline.stats import interval, latency

ROOT = Path(__file__).resolve().parents[2]
SIZES = (256, 2000)
BATCH, BLOCK = 128, 16 * 1024
ORDER = ("normal", "audit", "audit", "normal") * 5
BUDGET = sum(SIZES) * 2 * BLOCK * len(ORDER)
WRITES = ("first_ns", "second_ns")
BATCHES = ("pin_ns", "install_ns", "detach_ns", "reopen_ns")


def receipt(row, count, arm):
    fields = {"arm", "files", "verified", "batch", "block_bytes", "prepare_ns",
              "cpu_100ns", *WRITES, *BATCHES}
    if not isinstance(row, dict) or set(row) not in (fields, fields | {"process_write_bytes"}):
        raise ValueError("unexpected diagnostic receipt")
    for field in set(row) - {"arm", *WRITES, *BATCHES}:
        if type(row[field]) is not int or not 0 < row[field] < 2**63:
            raise ValueError("invalid counter")
    if (row["arm"] != arm or row["files"] != count or row["verified"] != count
            or row["batch"] != BATCH or row["block_bytes"] != BLOCK):
        raise ValueError("unexpected scale, arm or readback")
    for field in (*WRITES, *BATCHES):
        expected = count if field in WRITES else (count + BATCH - 1) // BATCH
        values = row[field]
        if not isinstance(values, list) or len(values) != expected or any(
                type(n) is not int or not 0 < n < 2**63 for n in values):
            raise ValueError("incomplete or invalid timings")


def ranks(values):
    samples = latency(values)
    return {key: samples[key] for key in ("p50", "p95")}


def arm_summary(count, rows):
    logical = len(rows) * count * 2 * BLOCK
    widths = [min(BATCH, count - start) for start in range(0, count, BATCH)]
    result = {
        "logical_write_bytes": logical,
        "cpu_seconds_per_gib_written": sum(row["cpu_100ns"] for row in rows) * 1e-7 * (1 << 30) / logical,
        "prepare_ns": ranks([row["prepare_ns"] for row in rows]),
    }
    if "process_write_bytes" in rows[0]:
        result["process_write_bytes"] = sum(row["process_write_bytes"] for row in rows)
    for field in WRITES:
        result[field] = ranks([value for row in rows for value in row[field]])
    for field in BATCHES:
        per_file = [total / width for row in rows for total, width in zip(row[field], widths, strict=True)]
        result[field.removesuffix("_ns") + "_per_file_ns"] = ranks(per_file)
    return result


def summarize(count, rows):
    if count not in SIZES or len(rows) != len(ORDER):
        raise ValueError("incomplete paired series")
    for row, arm in zip(rows, ORDER, strict=True):
        receipt(row, count, arm)
        if row.keys() != rows[0].keys():
            raise ValueError("inconsistent process counters")
    groups = {arm: [row for row in rows if row["arm"] == arm] for arm in ("normal", "audit")}
    # Each adjacent pair has one of each arm even when the order reverses.
    a = [median(row["second_ns"]) for row in groups["normal"]]
    b = [median(row["second_ns"]) for row in groups["audit"]]
    ratios = [y / x for x, y in zip(a, b, strict=True)]
    return {
        **{arm: arm_summary(count, group) for arm, group in groups.items()},
        "median_delta_ns": median(y - x for x, y in zip(a, b, strict=True)),
        "ratio": {**interval(ratios), "median": median(ratios)},
    }


def worker(binary, scratch, count, arm):
    request = f"{arm} {count}"
    if sys.platform == "win32":
        from bench.file_io import counters
        return counters.run(binary, scratch, request, command="file-reopen")

    import resource
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    output = subprocess.check_output([binary, "file-reopen"], cwd=scratch,
                                     input=(request + "\n").encode("ascii"), timeout=120)
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    cpu = after.ru_utime - before.ru_utime + after.ru_stime - before.ru_stime
    return {**json.loads(output), "cpu_100ns": round(cpu * 1e7)}


def measure(binary, folder):
    raw = folder / "arms.jsonl"
    results = {}
    planned = 0
    with raw.open("xb") as output:
        for count in SIZES:
            rows = []
            for slot, arm in enumerate(ORDER):
                cost = count * 2 * BLOCK
                planned += cost
                attempt = {"files": count, "slot": slot, "arm": arm, "planned_bytes": cost}
                output.write(json.dumps(attempt).encode() + b"\n")
                output.flush()
                with tempfile.TemporaryDirectory(dir=folder) as scratch:
                    row = worker(binary, scratch, count, arm)
                receipt(row, count, arm)
                output.write(json.dumps(row).encode() + b"\n")
                rows.append(row)
            results[count] = summarize(count, rows)
    return {"diagnostic_only": True, "logical_write_bytes": planned, "sizes": results,
            "sha256": hashlib.sha256(raw.read_bytes()).hexdigest()}


def prepare():
    if sys.platform == "win32":
        from bench.file_io import diagnostic
        return diagnostic.prepare()
    report = subprocess.check_output([
        "cargo", "bench", "--locked", "--offline", "--manifest-path", "tests/Cargo.toml",
        "--bench", "file_io", "--no-run", "--message-format=json-render-diagnostics",
    ], cwd=ROOT, encoding="utf-8")
    targets = [item for item in map(json.loads, report.splitlines())
               if item.get("reason") == "compiler-artifact" and item["target"]["kind"] == ["bench"]
               and item["target"]["name"] == "file_io" and item.get("executable")]
    if len(targets) != 1 or targets[0]["features"]:
        raise ValueError("expected one file benchmark without native features")
    parent = ROOT / "target"
    parent.mkdir(exist_ok=True)
    return Path(targets[0]["executable"]).resolve(strict=True), parent


def main():
    if sys.argv[1:] != ["--run"]:
        raise ValueError("file-reopen requires --run")
    binary, parent = prepare()
    if shutil.disk_usage(parent).free * 2 < BUDGET * 3:
        raise ValueError("insufficient space for diagnostic")
    folder = Path(tempfile.mkdtemp(prefix="file-reopen-", dir=parent))
    print(f"File identity diagnostic {folder.name}, {BUDGET} logical write bytes", flush=True)
    print(json.dumps(measure(binary, folder), allow_nan=False))


def failure(error):
    if isinstance(error, subprocess.TimeoutExpired):
        return "file diagnostic child timed out"
    if isinstance(error, subprocess.CalledProcessError):
        return f"file diagnostic child exited with code {error.returncode}"
    if isinstance(error, OSError):
        return f"file diagnostic I/O failed (errno {error.errno})"
    return "file diagnostic requires --run, a supported local volume and complete evidence"


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"FAIL: {failure(error)}")
