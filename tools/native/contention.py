"""Measure the production disk queue with an in-memory host and no remote peers."""

from collections import defaultdict
import csv
import io
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from check import artifacts, capture, executable_name, prepare, run
from compilation import audit
from sources import ROOT, require

BLOCK = 16 * 1024
TRANSFER = 1 << 20
WIDTHS = (BLOCK, TRANSFER, 4 << 20)
NORMAL = ("off", "authorized_idle", "cold32", "warm32", "tail32", "flush32",
          "A_to_B", "regrant_A", "revoke_flush32", "write_flush32")
STRESS = ("AB32", "AB_flush32")
TIMING = ("enqueue_us", "wait_after_enqueue_us", "first_callback_us", "last_callback_us")
COLUMNS = ("blocks_per_piece", "piece_bytes", "play_pieces", "case", "iteration",
           *TIMING, "play_io", "upload_io", "upload_io_before_play", "upload_callbacks_before_play")


def requests(mode, size):
    """Expected total upload reads and reads serviced ahead of playback.

    A cold fill reads its piece in host requests of up to one transfer.
    """
    if mode in ("off", "authorized_idle", "warm32"):
        return 0, 0
    if mode == "revoke_flush32":
        return 1, 1
    total = size // min(size, TRANSFER) * (2 if mode in STRESS else 1)
    ahead = total if mode in ("tail32", "flush32", "AB_flush32") else 1
    return total, ahead


def quantiles(values):
    ordered = sorted(values)
    require(all(math.isfinite(value) and value >= 0 for value in ordered), "invalid disk time")
    # Do not label the maximum of the short stress run as a tail percentile.
    ranks = (50, 95, 99) if len(ordered) >= 100 else (50,)
    return {f"p{rank}": ordered[(rank * len(ordered) - 1) // 100] for rank in ranks}


def summarize(data, normal, stress):
    reader = csv.DictReader(io.StringIO(data))
    require(tuple(reader.fieldnames or ()) == COLUMNS, "unexpected disk measurement format")
    required = {(width, pieces, mode): (stress if mode in STRESS else normal)
                for width in WIDTHS for pieces in (1, 2) for mode in NORMAL + STRESS}
    groups = defaultdict(dict)
    for row in reader:
        require(None not in row and None not in row.values(), "incomplete disk measurement")
        size, pieces, mode = int(row["piece_bytes"]), int(row["play_pieces"]), row["case"]
        key = size, pieces, mode
        trial = int(row["iteration"])
        require(key in required and 0 <= trial < required[key] and trial not in groups[key],
                "unexpected disk trial")
        blocks = size // BLOCK
        require(int(row["blocks_per_piece"]) == blocks and int(row["play_io"]) == pieces * blocks,
                "unexpected playback volume")
        actual = int(row["upload_io"]), int(row["upload_io_before_play"])
        require(actual == requests(mode, size), "unexpected upload volume or fence order")
        require(0 <= int(row["upload_callbacks_before_play"]) <= 32, "excess upload callbacks")
        timing = {field: float(row[field]) for field in TIMING}
        require(timing["last_callback_us"] >= timing["first_callback_us"] >= timing["enqueue_us"],
                "inconsistent disk callbacks")
        groups[key][trial] = timing

    summary = []
    for (width, pieces, mode), trials in required.items():
        group = groups[width, pieces, mode]
        require(len(group) == trials, "missing disk trial")
        total, ahead = requests(mode, width)
        summary.append(dict(piece_bytes=width, play_pieces=pieces, case=mode, trials=trials,
                            upload_reads=total, upload_reads_before_play=ahead,
                            **{field: quantiles([r[field] for r in group.values()])
                               for field in TIMING}))
    return summary


def build_probe(relative: Path) -> Path:
    """Link disk experiments against this invocation's optimized bridge."""
    host = prepare(release=True, sanitizer="")
    report = capture("cargo", "build", "--locked", "--offline", "--target", host, "--release",
                     "--no-default-features", "--features", "native", "-p", "ito-lt-sys",
                     "--example", "abi", "--message-format=json-render-diagnostics")
    messages = [json.loads(line) for line in report.splitlines()]
    _, build = artifacts(messages)
    run("cmake", "--build", str(build), "--target", relative.name,
        "--parallel", os.environ["CARGO_BUILD_JOBS"])
    audit(build, "", messages)
    probe = (build / "probe" / relative.with_name(executable_name(relative.name))).resolve(strict=True)
    run(sys.executable, "-B", "tools/native/linkage.py", "--disk", str(probe))

    return probe


def check(*, verification=False, upload_hits=False):
    probe = build_probe(Path("probe_contention"))
    if verification or upload_hits:
        args = ["hits"] if upload_hits else ["verify", "256"]
        try:
            subprocess.run([str(probe), *args], check=True, timeout=120)
        except subprocess.TimeoutExpired:
            raise ValueError("in-memory disk experiment timed out") from None
        return

    normal, stress = 100, 5
    parent = ROOT / "target/ci/contention"
    parent.mkdir(parents=True, exist_ok=True)
    try:
        raw = subprocess.check_output([str(probe), str(normal), str(stress)], text=True, timeout=480)
    except subprocess.TimeoutExpired:
        raise ValueError("disk queue did not drain by the experiment deadline") from None
    summary = summarize(raw, normal, stress)
    directory = Path(tempfile.mkdtemp(dir=parent, prefix="run-"))
    (directory / "samples.csv").write_text(raw)
    (directory / "summary.json").write_text(json.dumps(summary, indent=2, allow_nan=False) + "\n")
    print(f"PASS: {len(summary)} disk contention conditions in {directory.relative_to(ROOT)}")
