"""A child cannot publish a checkpoint. The supervisor awaits descriptor drain."""

from contextlib import ExitStack
from dataclasses import dataclass
import fcntl
import os
from pathlib import Path
import signal
from subprocess import PIPE, Popen
from time import monotonic_ns

from segments.ledger import PIECES, count_bits

BLOCK = 1 << 14


def piece(index):
    return bytes([index % 251 + 1]) * BLOCK


@dataclass(frozen=True)
class Sample:
    repaired: set
    work_ns: int
    drain_ns: int


def custody(stack: ExitStack, directory: Path):
    # Keep all three objects alive across the experiment, as in checkpoint.py.
    pins = []
    for path in [directory, directory / "payload.bin", directory / "boundary.bin"]:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
        stack.callback(os.close, fd)
        info = os.fstat(fd)
        pins.extend([info.st_dev, info.st_ino])
    return " ".join(str(value) for value in pins)


def exclusive(fd):
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return False
    fcntl.flock(fd, fcntl.LOCK_UN)
    return True


def run(binary, root, pins, segment, *, kill=False, reject=False):
    start = monotonic_ns()
    with Popen([binary, root], stdin=PIPE, stdout=PIPE, text=True) as worker:
        try:
            print(pins, f"{segment:0{PIECES}b}"[::-1], file=worker.stdin, flush=True)
            repairs = set()
            while True:
                line = worker.stdout.readline().split()
                if line[:1] != ["NEED"]:
                    break
                index = int(line[1])
                assert 0 <= index < PIECES and segment & (1 << index) and index not in repairs
                repairs.add(index)
                data = bytes(BLOCK) if reject else piece(index)
                print(data.hex(), file=worker.stdin, flush=True)
            if reject:
                assert not line and repairs and worker.wait(timeout=10) == 1
                return None
            assert line == ["READY", str(count_bits(segment)), str(len(repairs))], line
            ready = monotonic_ns()
            fd = os.open(root, os.O_RDONLY)
            try:
                assert not exclusive(fd)
                if kill:
                    worker.kill()
                    assert worker.wait(timeout=10) == -signal.SIGKILL
                else:
                    print("CLOSE", file=worker.stdin, flush=True)
                    assert worker.stdout.readline().strip() == "CLOSED"
                    assert worker.wait(timeout=10) == 0
                assert exclusive(fd)
            finally:
                os.close(fd)
            return Sample(repairs, ready - start, monotonic_ns() - ready)
        finally:
            if worker.poll() is None:
                worker.kill()
