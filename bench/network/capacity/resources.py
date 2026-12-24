"""Read live process counters while the benchmark waits on a pipe.

Comparisons use deltas on one platform. RSS includes mapped libraries and
allocator high water, so closing the last session need not return it to zero.
"""

import os
from pathlib import Path
import subprocess
import sys
from typing import NamedTuple


class Resources(NamedTuple):
    threads: int
    rss_kib: int
    sockets: int


def _linux(pid: int) -> Resources:
    proc = Path("/proc") / str(pid)
    with (proc / "smaps_rollup").open(encoding="ascii") as rollup:
        rss = next(line.split() for line in rollup if line.startswith("Rss:"))
    if len(rss) != 3 or rss[2] != "kB":
        raise ValueError("unrecognized resident size")
    threads = len(list((proc / "task").iterdir()))
    sockets = sum(os.readlink(fd).startswith("socket:") for fd in (proc / "fd").iterdir())
    return Resources(threads, int(rss[1]), sockets)


def _darwin(pid: int) -> Resources:
    def lines(*command):
        output = subprocess.check_output(command, timeout=10, env=dict(os.environ, LC_ALL="C"))
        return output.splitlines()

    # The final pid column remains numeric on each thread row, including
    # continuations without process details. Do not count the header.
    number = str(pid)
    threads = sum(row.split()[-1] == number.encode()
                  for row in lines("/bin/ps", "-M", "-p", number, "-o", "pid=") if row.strip())
    rss, = lines("/bin/ps", "-p", number, "-o", "rss=")
    descriptors = lines("/usr/sbin/lsof", "-nP", "-p", number, "-Fft")
    if not descriptors or descriptors[0] != b"p" + number.encode():
        raise ValueError("missing process descriptor listing")
    sockets = sum(row in (b"tIPv4", b"tIPv6", b"tunix", b"tsock") for row in descriptors)
    return Resources(threads, int(rss), sockets)


def sample(pid: int) -> Resources:
    if sys.platform == "linux":
        values = _linux(pid)
    elif sys.platform == "darwin":
        values = _darwin(pid)
    else:
        raise ValueError("unsupported observer")
    if values.threads < 1 or values.rss_kib < 1:
        raise ValueError("invalid process counters")
    return values


def open_handles(pid: int) -> int:
    """Count numeric file descriptors, excluding cwd and mapped images."""
    if sys.platform == "linux":
        return len(list((Path("/proc") / str(pid) / "fd").iterdir()))
    if sys.platform != "darwin":
        raise ValueError("unsupported observer")
    rows = subprocess.check_output(
        ["/usr/sbin/lsof", "-nP", "-p", str(pid), "-Ff"],
        timeout=10, env=dict(os.environ, LC_ALL="C"),
    ).splitlines()
    if not rows or rows[0] != b"p" + str(pid).encode():
        raise ValueError("missing process descriptor listing")
    return sum(row.startswith(b"f") and row[1:].isdigit() for row in rows[1:])
