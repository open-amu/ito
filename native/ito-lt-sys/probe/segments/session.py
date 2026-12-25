"""A child cannot publish a checkpoint. The supervisor awaits descriptor drain."""

from contextlib import ExitStack
from dataclasses import dataclass
import os
from pathlib import Path
from subprocess import PIPE, Popen
from time import monotonic_ns

from segments.ledger import PIECES, count_bits
from supervisor import KILLED, custody as pin, exclusive, open_directory, proof_line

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
    _, _, objects = pin(stack, directory, ("payload.bin", "boundary.bin"))
    return " ".join(map(proof_line, objects))


def run(binary, root, pins, segment, *, kill=False, reject=False, eof=False):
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
            fd = open_directory(root)
            try:
                assert not exclusive(fd)
                if eof:
                    # Windows reports a forced termination as 1. Dropping
                    # the control pipe at the same barrier must be distinct.
                    assert worker.poll() is None
                    worker.stdin.close()
                    status = worker.wait(timeout=10)
                    assert status == 2, f"expected a protocol error after READY, got {status}"
                    assert not worker.stdout.read(1)
                elif kill:
                    assert worker.poll() is None
                    worker.kill()
                    assert worker.wait(timeout=10) == KILLED
                    assert not worker.stdout.read(1)
                else:
                    print("CLOSE", file=worker.stdin, flush=True)
                    assert worker.stdout.readline().strip() == "CLOSED"
                    assert worker.wait(timeout=10) == 0
                assert exclusive(fd, after_kill=kill)
            finally:
                os.close(fd)
            return Sample(repairs, ready - start, monotonic_ns() - ready)
        finally:
            if worker.poll() is None:
                worker.kill()
