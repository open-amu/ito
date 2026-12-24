"""Run one offline managed reselection sample or one abrupt-exit audit."""

import argparse
import json
import os
import select
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

if not __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.capacity.resources import open_handles
from bench.network.recheck.sample import LENGTH, MIB, metainfo


def report(lines, counts, interrupt):
    """Accept one complete, ordered protocol only. Never forward child output."""
    if len(counts) < 2 or counts[0] < 3 or counts[0] != counts[-1]:
        raise ValueError("descriptor imbalance")
    data = dict(handles_before=counts[0], handles_after=counts[-1])
    if interrupt:
        if lines != ["ready", "recovered", "closed"] or len(counts) != 2:
            raise ValueError("incomplete interruption")
        return dict(data, interrupt=interrupt, recovered=True)
    if (len(lines) != 5 or lines[:3] != ["ready", "active", "active"] or lines[4] != "closed"
            or len(counts) != 4 or min(counts[1:3]) <= counts[0]):
        raise ValueError("missing live descriptor sample")
    tag, elapsed, granted, closed = lines[3].split(" ")
    if tag != "timing" or not all(s.isdigit() and s.isascii() for s in (elapsed, granted, closed)):
        raise ValueError("malformed timing")
    elapsed, granted, closed = map(int, (elapsed, granted, closed))
    if not (0 < elapsed <= 120_000_000_000 and 0 < granted <= closed <= 120_000_000_000):
        raise ValueError("invalid observation order")
    return dict(data, handles_active=min(counts[1:3]), recheck_ns=elapsed,
                remove_to_stop_ns=granted, remove_to_close_ns=closed)


def records(child):
    """Consume at most five lines. Bound the wait even on a partial record."""
    pending = b""
    deadline = time.monotonic() + 180
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([child.stdout], [], [], remaining)[0]:
            raise ValueError("measurement timeout")
        block = os.read(child.stdout.fileno(), 256)
        if not block:
            if pending or child.wait(timeout=10):
                raise ValueError("incomplete probe")
            return
        rows = (pending + block).split(b"\n")
        pending = rows.pop()
        if len(pending) > 128:
            raise ValueError("oversized response")
        for row in rows:
            if len(row) > 128:
                raise ValueError("oversized record")
            yield row.decode("ascii")
            deadline = time.monotonic() + 180


def collect(args, directory):
    command = [args.binary.resolve(strict=True), str(args.piece_bytes),
               str(args.retained_percent), args.advance, args.interrupt or "measure"]
    (directory / "recheck.torrent").write_bytes(metainfo(args.piece_bytes))
    lines, counts = [], []
    with subprocess.Popen(command, cwd=directory, env=dict(os.environ, TMPDIR=str(directory)),
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, start_new_session=True) as child:
        try:
            for line in records(child):
                lines.append(line)
                if len(lines) > 5:
                    raise ValueError("unexpected record")
                if line in ("ready", "active", "closed"):
                    counts.append(open_handles(child.pid))
                    child.stdin.write(b"+")
                    child.stdin.flush()
            return report(lines, counts, args.interrupt)
        finally:
            if child.poll() is None:
                # The crash probe has its own child. Neither process may
                # inherit an output directory past a cancelled observation.
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass


def execute(args):
    with tempfile.TemporaryDirectory(prefix="ito-recheck-") as scratch:
        result = collect(args, Path(scratch).resolve())
    if not args.interrupt:
        result["retained_bytes"] = LENGTH * args.retained_percent // 100
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--piece-bytes", type=int, choices=(MIB, 4 * MIB), required=True)
    parser.add_argument("--retained-percent", type=int, choices=(0, 25, 75), required=True)
    parser.add_argument("--advance", choices=("owner", "pump"), required=True)
    parser.add_argument("--interrupt", choices=("stage", "reset", "recheck"))
    args = parser.parse_args()
    if args.interrupt and args.retained_percent == 0:
        parser.error("interruption evidence requires retained data")
    result = execute(args)
    print(json.dumps(dict(result, piece_bytes=args.piece_bytes, advance=args.advance,
                          retained_percent=args.retained_percent)))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError):
        sys.exit("FAIL: incomplete reselection evidence")
