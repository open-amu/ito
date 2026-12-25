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
        if status == 0 or (os.name == "posix" and status != -signal.SIGKILL):
            raise RuntimeError("owner ran normal cleanup")
    return record.strip()


def pressure(executable):
    for scenario in ("writes", "uploads"):
        if interrupt(executable, scenario) != b"saturated":
            raise RuntimeError("missing disk pressure")
        subprocess.run([executable, "recover"], check=True, timeout=25)


if __name__ == "__main__":
    pressure(*sys.argv[1:])
