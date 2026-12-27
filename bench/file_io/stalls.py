"""Two reversed rounds, 70 seconds per fresh NTFS payload. No retries."""

import ctypes as ct
from ctypes import wintypes as w
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from bench.baseline.stats import latency
from bench.file_io import batches, counters, diagnostic
from bench.file_io.batches import ORDER, SCATTERED_ORDER, check, choose
from tools.windows.fixtures import api

SECOND = 1_000_000_000
STOP = 70 * SECOND
MIB = 1 << 20
BLOCK = MIB // 64
# First physical piece for the fixed permutation of 70 * rate pieces.
FIRST = {50: 1445, 150: 2945}


def power():
    status = ct.create_string_buffer(12)
    if not api("kernel32", "GetSystemPowerStatus", w.BOOL, w.LPVOID)(status) or status.raw[0] != 1:
        raise ValueError("requires AC power")


def integers(items):
    check(all(type(v) is int and v >= 0 for v in items))


def span(values):
    integers(values)
    due, before, end = values
    check(due <= before <= end)
    return end - due


def summary(values):
    times = latency(values)
    return [times["p50"], times["p95"], max(values)]


def receipt(record, arm, rate, *, scattered=False, batch_mib=None):
    check((record["arm"], record["rate"]) == (arm, rate))
    if batch_mib is None:
        check("batch_mib" not in record)
    else:
        check(scattered and arm == "B" and batch_mib in batches.SIZES)
        check(type(record.get("batch_mib")) is int and record["batch_mib"] == batch_mib)
    count = record["blocks"]
    integers([count, record["cpu_100ns"], record["process_write_bytes"],
              record["discarded_ns"], record["overlap"]])
    check(0 < count <= 70 * rate * 64 and record["overlap"] <= count)
    check(record["process_write_bytes"] >= count * BLOCK)
    if scattered:
        first, eof = record.get("scattered_first_piece"), record.get("eof_bytes")
        integers([first, eof])
        check(arm in ("A", "B") and first == FIRST[rate])
        check(eof % BLOCK == 0 and count * BLOCK <= eof <= 70 * rate * MIB)
        check(eof >= first * MIB + min(count, 64) * BLOCK)
    else:
        check("scattered_first_piece" not in record and "eof_bytes" not in record)
    fences = record["checks"]
    check(len(fences) == 2)
    previous = written = 0
    pauses = []
    for start, owner, end, blocks in fences:
        integers([blocks])
        check(start >= previous + 30 * SECOND and written < blocks < count)
        pauses.append(span([start, owner, end]))
        previous, written = end, blocks
    final = span(record["end"])
    check(record["end"][0] >= STOP)
    recovery = previous + 5 * SECOND
    check(recovery <= STOP and record["end"][0] >= previous)
    span(record["recovery"])
    check(recovery <= record["recovery"][2] <= STOP and record["recovery"][1] >= previous)
    reads = record["reads"]
    check(len(reads) == 1399)
    last = 0
    for i, row in enumerate(reads, 1):
        span(row)
        check(row[0] == i * (SECOND // 20) and last <= row[1] and row[2] <= record["end"][0])
        last = row[2]
    check(any(previous <= before and recovery <= end <= STOP for _, before, end in reads))
    early = record["early"]
    batch_blocks = (batch_mib or 128) * MIB // BLOCK
    check(len(early) == (0 if arm == "A" else count // batch_blocks))
    if arm == "A":
        check(record["overlap"] == 0)
    last = 0
    for begin, end in early:
        integers([begin, end])
        check(last <= begin <= end <= record["end"][1])
        check(all(end <= owner or begin >= done for _, owner, done, _ in fences))
        last = end
    for key in ("write_ns", "wait_ns"):
        times = record[key]
        integers(times)
        check(len(times) == 3 and times == sorted(times))
    check(record["wait_ns"][2] == span(record["worst"]))
    check(all(a <= b for a, b in zip(record["write_ns"], record["wait_ns"])))
    service = summary([end - before for _, before, end in reads])
    waiting = summary([span(row) for row in reads])
    size = {} if batch_mib is None else {"batch_mib": batch_mib}
    return dict(**size, arm=arm, rate=rate, blocks=count, mib_s=count / 64 / 70, read_ns=service,
                read_wait_ns=waiting, write_ns=record["write_ns"], write_wait_ns=record["wait_ns"],
                checkpoint_ns=pauses, early_ns=summary([b - a for a, b in early]) if early else [],
                final_ns=final, cpu_s_gib=record["cpu_100ns"] / 1e7 * (1 << 30) / (count * BLOCK),
                process_write_bytes=record["process_write_bytes"])


def measure(binary, folder, *, scattered=False, compare_batches=False):
    check(not compare_batches or scattered)
    raw = folder / "arms.jsonl"
    report = []

    def trial(arm, rate, batch_mib=None):
        power()
        planned = rate * MIB * 70
        check(shutil.disk_usage(folder).free >= planned + 2 * (1 << 30))
        attempt = dict(index=len(report), arm=arm, rate=rate, planned_bytes=planned)
        workload = f"{arm} {rate}"
        if scattered:
            attempt["scattered"] = True
            workload += " scattered"
        if batch_mib is not None:
            attempt["batch_mib"] = batch_mib
            workload += f" {batch_mib}"
        print(json.dumps(attempt), flush=True)
        output.write(json.dumps(attempt).encode() + b"\n")
        output.flush()
        with tempfile.TemporaryDirectory(dir=folder) as scratch:
            row = counters.run(binary, scratch, workload, command="windows-writeback")
        output.write(json.dumps(row).encode() + b"\n")
        output.flush()
        power()
        sample = receipt(row, arm, rate, scattered=scattered, batch_mib=batch_mib)
        report.append(sample)
        print(json.dumps(sample), flush=True)
        return sample

    with raw.open("xb") as output:
        if compare_batches:
            result = batches.compare(trial)
        else:
            for arm, rate in (SCATTERED_ORDER if scattered else ORDER):
                trial(arm, rate)
            result = dict(choice=choose(report, scattered=scattered))
    return dict(**result, written_bytes=sum(r["blocks"] for r in report) * BLOCK,
                sha256=hashlib.sha256(raw.read_bytes()).hexdigest())


def main():
    args = sys.argv[1:]
    if sys.platform != "win32" or args not in (["--run"], ["--run", "--scattered"], ["--run", "--batches"]):
        raise ValueError("windows-writeback --run writes up to 84,000 MiB, "
                         "--run --scattered up to 56,000 MiB, --run --batches up to 70,000 MiB")
    power()
    binary, parent = diagnostic.prepare()
    folder = Path(tempfile.mkdtemp(prefix="writeback-", dir=parent))
    print(f"Windows writeback diagnostic: {folder.name}", flush=True)
    if args == ["--run", "--batches"]:
        result = measure(binary, folder, scattered=True, compare_batches=True)
    else:
        result = measure(binary, folder, scattered=args == ["--run", "--scattered"])
    print(json.dumps(result))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"FAIL: {error}")
