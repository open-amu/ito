"""Compare the same profile with no driver, live reservations and verified data.

The observer owns all subprocesses. Each exchange has a bounded pipe record
and deadline. A failed assertion kills and reaps peers before deleting files.
"""

import json
import os
import platform
import re
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack, contextmanager
from pathlib import Path
from statistics import median

from resources import sample

PROBE = Path(__file__).resolve().parents[3] / "native" / "ito-lt-sys" / "probe"
sys.path.insert(0, str(PROBE))
from run import ProtocolError, finish, launch, message, receive, require

LIMIT = 8
ROUNDS = 3


def seed_identity(child) -> bytes:
    data = bytearray()
    deadline = time.monotonic() + 40
    while data.count(b"\n") < 2:
        part = receive(child, deadline)
        require(part and len(data) + len(part) <= 96, "invalid seed response")
        data.extend(part)
    require(re.fullmatch(rb"[0-9]{1,5}\nmagnet:\?xt=urn:btih:[0-9a-fA-F]{40}\n", data)
            and 0 < int(data.splitlines()[0]) <= 65535, "unexpected seed identity")
    return bytes(data)


def send(child, data: bytes):
    child.stdin.write(data)
    child.stdin.flush()


@contextmanager
def measured(bench: Path, work: Path):
    # A timed-out child cannot clean its own SQLite and managed directories.
    # Keep both beneath the supervisor's disposable root, separate from seeds.
    work.mkdir()
    with subprocess.Popen([bench], cwd=work, env=dict(os.environ, TMPDIR=str(work)),
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        try:
            yield child
        finally:
            if child.poll() is None:
                child.kill()


def observe(worker, mode: str, count: int):
    stages = ["baseline", "reserved"]
    if count == LIMIT:
        stages.append("rejected")
    stages.extend(("connected", "active"))
    if count == LIMIT:
        stages.append("reused")
    stages.append("released")
    samples = {}
    for stage in stages:
        fields = message(worker, time.monotonic() + 90).split()
        require(len(fields) == 2 and fields[0] == stage.encode() and fields[1].isdigit(),
                "unexpected capacity barrier")
        values = sample(worker.pid)
        samples[stage] = dict(values._asdict(), elapsed_ns=int(fields[1]))
        send(worker, b"next\n")
    finish(worker, time.monotonic() + 15)
    baseline = samples["baseline"]
    for stage in ("reserved", "active"):
        require(samples[stage]["threads"] >= baseline["threads"] + count,
                "missing owner threads")
    if mode == "direct":
        require(samples["reserved"]["sockets"] == baseline["sockets"],
                "idle direct transfer opened sockets")
    require(samples["active"]["sockets"] >= baseline["sockets"] + count,
            "missing active peer sockets")
    for key in ("threads", "sockets"):
        require(samples["released"][key] == baseline[key], "session resources still live")
        if count == LIMIT:
            require(samples["reused"][key] == samples["active"][key], "slot reuse mismatch")
    return samples


def trial(bench: Path, seed: Path, mode: str, count: int):
    with tempfile.TemporaryDirectory(prefix="ito-capacity-") as directory, ExitStack() as held:
        work = Path(directory)
        sources = []
        for index in range(count + int(count == LIMIT)):
            root = work / str(index)
            root.mkdir()
            offer = "secure-a" if mode == "swarm" else "gated"
            sources.append(held.enter_context(launch(seed, root, root, "v1", offer, hold=True)))
        endpoints = b"".join(seed_identity(source) for source in sources)
        with measured(bench, work / "client") as worker:
            send(worker, f"{mode}\n{count}\n".encode() + endpoints)
            samples = observe(worker, mode, count)
        for source in sources:
            require(source.poll() is None, "seed exited early")
            source.stdin.close()
        for source in sources:
            finish(source, time.monotonic() + 15)
        return samples


def main():
    bench = Path(os.environ["ITO_LT_BENCH"]).resolve(strict=True)
    seed = Path(os.environ["ITO_LT_SEED"]).resolve(strict=True)
    for mode in ("direct", "swarm"):
        for count in (1, LIMIT):
            trials = [trial(bench, seed, mode, count) for _ in range(ROUNDS)]
            elapsed = median(t["reserved"]["elapsed_ns"] for t in trials)
            print(json.dumps(dict(platform=sys.platform, arch=platform.machine(), mode=mode,
                                  sessions=count, reserve_median_ns=elapsed, trials=trials)),
                  flush=True)


if __name__ == "__main__":
    try:
        main()
    except ProtocolError as error:
        sys.exit(f"FAIL: {error}")
    except (OSError, ValueError, KeyError, StopIteration, subprocess.SubprocessError):
        sys.exit("FAIL: session capacity process or resource measurement failed")
