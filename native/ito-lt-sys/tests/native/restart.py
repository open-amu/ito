"""Hold a child at a verified native boundary until the supervisor kills it."""

from concurrent.futures import ThreadPoolExecutor
import os
import signal
import subprocess
import sys


def interrupt(executable, scenario):
    # The child keeps stdin open until SIGKILL. Reap it even if it never
    # publishes the marker, before waiting for the pipe reader to exit.
    with ThreadPoolExecutor(max_workers=1) as reader, subprocess.Popen(
        [executable, scenario], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as owner:
        try:
            record = reader.submit(owner.stdout.readline, 256).result(timeout=20)
            if owner.poll() is not None or not record.endswith(b"\n"):
                raise RuntimeError("owner missed the interruption barrier")
        finally:
            owner.kill()
            status = owner.wait(timeout=10)
        expected = 1 if os.name == "nt" else -signal.SIGKILL
        if status != expected:
            raise RuntimeError("owner ran normal cleanup")
    return record.strip()


def pressure(executable):
    for scenario in ("writes", "uploads"):
        if interrupt(executable, scenario) != b"saturated":
            raise RuntimeError("missing disk pressure")
        subprocess.run([executable, "recover"], check=True, timeout=25)


def checkpoint(compatible, incompatible):
    record = interrupt(compatible, "capture")
    previous, count, held, payload = record.split()
    if not int(previous) or (count, held, payload) != (b"1", b"1", b"abc"):
        raise RuntimeError("missing held piece or host bytes")
    for executable, expected in ((incompatible, b"rejected"), (compatible, b"verified")):
        result = subprocess.run(
            [executable, "restart"], input=record, stdout=subprocess.PIPE, check=True, timeout=25
        )
        if result.stdout.strip() != expected:
            raise RuntimeError("build did not consume the saved checkpoint")


if __name__ == "__main__":
    if sys.argv[1] == "disk":
        pressure(*sys.argv[2:])
    elif sys.argv[1] == "torrent":
        checkpoint(*sys.argv[2:])
    else:
        raise RuntimeError("unknown restart contract")
