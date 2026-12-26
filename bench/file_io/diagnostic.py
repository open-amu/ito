"""Interleave Windows file paths outside the formal baseline series."""

from ctypes import wintypes as w
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from bench.baseline.stats import latency
from bench.file_io import counters
from tools.windows.fixtures import api
from tools.windows.volume import local_directory

ROOT = Path(__file__).resolve().parents[2]
TARGET = "x86_64-pc-windows-msvc"
BLOCK, OPERATIONS = 16 * 1024, 1024
ORDER = ("plain", "managed", "managed", "plain") * 2
BUDGET = BLOCK * OPERATIONS * len(ORDER)


def receipt(record, arm):
    if (record.get("arm") != arm or record.get("block_bytes") != BLOCK
            or set(record) != {"arm", "block_bytes", "append_ns", "read_ns", "close_ns",
                               "cpu_100ns", "process_write_bytes"}):
        raise ValueError("unexpected file diagnostic receipt")
    for field in ("append_ns", "read_ns"):
        samples = record[field]
        if not isinstance(samples, list) or len(samples) != OPERATIONS:
            raise ValueError("missing or extra block times")
        if not all(type(value) is int and value >= 0 for value in samples):
            raise ValueError("invalid block timing")
    for field in ("close_ns", "cpu_100ns", "process_write_bytes"):
        if type(record[field]) is not int or record[field] < 0:
            raise ValueError("invalid process or close counter")


def summarize(records):
    """Pool block times per arm. CPU and transfer counters cover the entire child."""
    if len(records) != len(ORDER):
        raise ValueError("incomplete diagnostic")
    for arm, record in zip(ORDER, records):
        receipt(record, arm)
    result = {}
    for arm in ("plain", "managed"):
        rows = [row for row in records if row["arm"] == arm]
        payload = len(rows) * BLOCK * OPERATIONS
        ticks = sum(row["cpu_100ns"] for row in rows)
        result[arm] = {
            "logical_write_bytes": payload,
            "process_write_bytes": sum(row["process_write_bytes"] for row in rows),
            "cpu_seconds_per_gib_written": ticks * 1e-7 * (1 << 30) / payload,
            "close_ns": [row["close_ns"] for row in rows],
            **{key: latency([sample for row in rows for sample in row[key]])
               for key in ("append_ns", "read_ns")},
        }
    return {"diagnostic_only": True, "order": ORDER, "block_bytes": BLOCK, "arms": result}


def measure(binary, folder):
    """Charge each start before sending work. A failed arm ends the run without retry."""
    records = []
    raw = folder / "arms.jsonl"
    with raw.open("xb") as output:
        for slot, arm in enumerate(ORDER):
            attempt = {"slot": slot, "arm": arm, "planned_bytes": BLOCK * OPERATIONS}
            output.write(json.dumps(attempt).encode() + b"\n")
            output.flush()
            with tempfile.TemporaryDirectory(dir=folder) as scratch:
                record = counters.run(binary, scratch, arm)
            receipt(record, arm)
            output.write(json.dumps(record).encode() + b"\n")
            records.append(record)
    result = summarize(records)
    result["sha256"] = hashlib.sha256(raw.read_bytes()).hexdigest()
    return result


def benchmark(messages):
    matches = [item for item in messages if item.get("reason") == "compiler-artifact"
               and item["target"]["kind"] == ["bench"] and item["target"]["name"] == "file_io"
               and item.get("executable")]
    if len(matches) != 1 or matches[0]["features"] or not matches[0]["executable"].endswith(".exe"):
        raise ValueError("expected one non-native MSVC file benchmark")
    return Path(matches[0]["executable"]).resolve(strict=True)


def prepare():
    if (sys.platform != "win32" or os.environ.get("CI")
            or api("shell32", "IsUserAnAdmin", w.BOOL)()):
        raise ValueError("file diagnostics require a non-elevated local Windows host")
    if "host: " + TARGET not in subprocess.check_output(["rustc", "-vV"], text=True).splitlines():
        raise ValueError("expected x64 MSVC")
    parent = ROOT / "target/windows-diagnostics"
    for path in (parent.parent, parent):
        path.mkdir(exist_ok=True)
        if not local_directory(path):
            raise ValueError("expected a local directory without redirects")
    subprocess.run([sys.executable, "-B", "tools/check.py", "windows-volume", "NTFS", str(parent)],
                   cwd=ROOT, check=True, env={**os.environ, "CARGO_NET_OFFLINE": "true"})
    report = subprocess.check_output([
        "cargo", "bench", "--locked", "--offline", "--manifest-path", "tests/Cargo.toml",
        "--target", TARGET, "--bench", "file_io", "--no-run", "--message-format=json-render-diagnostics",
    ], cwd=ROOT, encoding="utf-8")
    binary = benchmark(json.loads(line) for line in report.splitlines())
    return binary, parent


def main():
    if len(sys.argv) != 1:
        raise ValueError("windows-io takes no arguments")
    binary, parent = prepare()
    if shutil.disk_usage(parent).free * 2 < BUDGET * 3:
        raise ValueError("insufficient space for the Windows diagnostic")
    folder = Path(tempfile.mkdtemp(prefix="run-", dir=parent))
    print(f"Windows file diagnostic: {folder.name}, {BUDGET} logical write bytes", flush=True)
    result = measure(binary, folder)
    print(json.dumps(result, allow_nan=False))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"FAIL: {error}")
