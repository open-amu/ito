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
from bench.file_io import counters, diagnostic
from tools.windows.fixtures import api

SECOND = 1_000_000_000
STOP = 70 * SECOND
MIB = 1 << 20
BLOCK = MIB // 64
ROUND = [(arm, 50) for arm in "ABC"] + [(arm, 150) for arm in "CBA"]
ORDER = ROUND + ROUND[::-1]
SCATTERED_ROUND = [(arm, rate) for arm, rate in ROUND if arm != "C"]
SCATTERED_ORDER = SCATTERED_ROUND + SCATTERED_ROUND[::-1]
# First physical piece for the fixed permutation of 70 * rate pieces.
FIRST = {50: 1445, 150: 2945}
LIMIT = 50_000_000


def check(valid):
    if not valid:
        raise ValueError("invalid writeback measurement")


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


def receipt(record, arm, rate, *, scattered=False):
    check((record["arm"], record["rate"]) == (arm, rate))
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
    check(len(early) == (0 if arm == "A" else count // 8192))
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
    return dict(arm=arm, rate=rate, blocks=count, mib_s=count / 64 / 70, read_ns=service,
                read_wait_ns=waiting, write_ns=record["write_ns"], write_wait_ns=record["wait_ns"],
                checkpoint_ns=pauses, early_ns=summary([b - a for a, b in early]) if early else [],
                final_ns=final, cpu_s_gib=record["cpu_100ns"] / 1e7 * (1 << 30) / (count * BLOCK),
                process_write_bytes=record["process_write_bytes"])


def choose(rows, *, scattered=False):
    order = SCATTERED_ORDER if scattered else ORDER
    check([(r["arm"], r["rate"]) for r in rows] == order)
    keep = {"B": True, "C": not scattered}
    half = len(order) // 2
    for offset in (0, half):
        group = rows[offset:offset + half]
        for row in group:
            arm = row["arm"]
            if arm == "A":
                continue
            stall = max(row["read_wait_ns"][2], row["write_wait_ns"][2])
            fence = max(row["checkpoint_ns"])
            reference = next(r for r in group if r["arm"] == "A" and r["rate"] == row["rate"])
            if arm == "B":
                # A runs writes and flushes serially. Its service maximum
                # excludes time queued behind its own checkpoints.
                limit = LIMIT
                if scattered and reference["write_ns"][2] > LIMIT:
                    limit = reference["write_ns"][2] * 5 // 4
                keep[arm] &= stall <= limit and fence < LIMIT
            else:
                # Equal windows and blocks make the strict 5% boundary exact.
                keep[arm] &= (max(stall, fence, row["early_ns"][2]) < 100_000_000
                              and row["blocks"] * 100 > reference["blocks"] * 95)
    return "B" if keep["B"] else "C" if keep["C"] else "A"


def measure(binary, folder, *, scattered=False):
    report = []
    written = 0
    raw = folder / "arms.jsonl"
    with raw.open("xb") as output:
        for index, (arm, rate) in enumerate(SCATTERED_ORDER if scattered else ORDER):
            power()
            planned = rate * MIB * 70
            check(shutil.disk_usage(folder).free >= planned + 2 * (1 << 30))
            attempt = dict(index=index, arm=arm, rate=rate, planned_bytes=planned)
            if scattered:
                attempt["scattered"] = True
            print(json.dumps(attempt), flush=True)
            output.write(json.dumps(attempt).encode() + b"\n")
            output.flush()
            with tempfile.TemporaryDirectory(dir=folder) as scratch:
                workload = f"{arm} {rate}" + (" scattered" if scattered else "")
                row = counters.run(binary, scratch, workload, command="windows-writeback")
            output.write(json.dumps(row).encode() + b"\n")
            output.flush()
            power()
            report.append(receipt(row, arm, rate, scattered=scattered))
            written += row["blocks"] * BLOCK
            print(json.dumps(report[-1]), flush=True)
    return dict(choice=choose(report, scattered=scattered), written_bytes=written,
                sha256=hashlib.sha256(raw.read_bytes()).hexdigest())


def main():
    scattered = sys.argv[1:] == ["--run", "--scattered"]
    if sys.platform != "win32" or (not scattered and sys.argv[1:] != ["--run"]):
        raise ValueError("windows-writeback --run writes up to 84,000 MiB, "
                         "--run --scattered up to 56,000 MiB")
    power()
    binary, parent = diagnostic.prepare()
    folder = Path(tempfile.mkdtemp(prefix="writeback-", dir=parent))
    print(f"Windows writeback diagnostic: {folder.name}", flush=True)
    print(json.dumps(measure(binary, folder, scattered=scattered)))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"FAIL: {error}")
