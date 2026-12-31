"""Observe one requested Linux loop detach within the original settle budget."""

import errno
import os
from pathlib import Path
import re
import subprocess
import sys
import time


def backing(slot):
    try:
        raw = (slot / "loop/backing_file").read_bytes()
    except FileNotFoundError:
        # An unavailable sysfs hierarchy is not a successful removal.
        slot.stat()
        return None
    return os.fsdecode(raw.removesuffix(b"\n"))


def wait(device, image):
    if not re.fullmatch(r"/dev/loop[0-9]+", device):
        raise ValueError("expected a whole loop device")
    slot = Path("/sys/class/block") / Path(device).name
    command = ["udevadm", "settle", "--timeout=10"]
    if os.geteuid() != 0:
        command = ["sudo", "-n", "--", *command]
    # The queue can already be empty while another process is still
    # closing its descriptor. Never repeat detach or reopen the device.
    deadline = time.monotonic() + 10
    subprocess.run(command, timeout=10, check=True)
    while True:
        observed = False
        try:
            owner = backing(slot)
        except OSError as error:
            if error.errno != errno.ENODEV:
                raise
            # A disappearing sysfs attribute can fail between open and
            # read. Only a subsequent observation may establish absence.
        else:
            observed = True
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f"{device} removal not confirmed within the settle budget")
        if observed and owner is None:
            return
        if observed and owner != image:
            raise RuntimeError(f"{device} no longer holds the test image")
        time.sleep(min(remaining, 0.01))


if __name__ == "__main__":
    wait(*sys.argv[1:])
