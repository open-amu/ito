"""Capture per-process Darwin counters and independently verify the CPU timebase."""

import ctypes as c
from dataclasses import dataclass
from functools import lru_cache
import os
import plistlib
import subprocess
import sys
import time


class _Usage(c.Structure):
    # sys/resource.h rusage_info_v4. Skip the UUID and all unrelated counters.
    _fields_ = [("_identity", c.c_uint8 * 16), ("user", c.c_uint64),
                ("system", c.c_uint64), ("_before_read", c.c_uint64 * 14),
                ("read", c.c_uint64),
                ("written", c.c_uint64), ("_qos", c.c_uint64 * 9),
                ("logical", c.c_uint64), ("footprint", c.c_uint64),
                ("_tail", c.c_uint64 * 6)]


@dataclass(frozen=True)
class Counters:
    cpu_ns: int
    disk_bytes: int
    logical_bytes: int
    footprint: int
    read_bytes: int = 0


def sample(pid):
    if sys.platform != "darwin":
        raise ValueError("macos required")
    lib = c.CDLL(None, use_errno=True)
    info = _Usage()
    timebase = (c.c_uint32 * 2)()
    if (lib.mach_timebase_info(c.byref(timebase)) or not all(timebase)
            or lib.proc_pid_rusage(pid, 4, c.byref(info)) != 0):
        raise OSError("process counters unavailable")
    cpu_ns = (info.user + info.system) * timebase[0] // timebase[1]
    return Counters(cpu_ns, info.written, info.logical, info.footprint, info.read)


def _inventory(*args):
    data = subprocess.check_output(args, stderr=subprocess.DEVNULL, timeout=10)
    return plistlib.loads(data)


def _driver(disk, inventory):
    drivers = [driver for driver in inventory if driver.get("IOClass") == "IOBlockStorageDriver"
               and any(media.get("BSD Name") == disk and media.get("Whole") is True
                       for media in driver.get("IORegistryEntryChildren", []))]
    if len(drivers) != 1:
        raise ValueError("missing or ambiguous storage counter")
    driver = drivers[0]
    key = driver.get("IORegistryEntryID")
    count = driver.get("Statistics", {}).get("Bytes (Write)")
    if type(key) is not int or type(count) is not int or count < 0:
        raise ValueError("missing write counters")
    return key, count


def _drivers():
    return _inventory("ioreg", "-a", "-l", "-r", "-c", "IOBlockStorageDriver", "-d", "2")


@lru_cache(maxsize=1)
def _physical_source(volume):
    from bench.baseline.preflight import VOLUME
    stores = _inventory("diskutil", "info", "-plist", str(volume or VOLUME))["APFSPhysicalStores"]
    if len(stores) != 1:
        raise ValueError("single internal store required")
    info = _inventory("diskutil", "info", "-plist", stores[0]["APFSPhysicalStore"])
    if not info["Internal"]:
        raise ValueError("not the internal drive")
    disk = info["ParentWholeDisk"]
    return disk, _driver(disk, _drivers())[0]


def device_written(volume=None):
    """Charge the physical SSD once. A detached fault image must not reduce the total."""
    disk, identity = _physical_source(volume)
    key, written = _driver(disk, _drivers())
    if key != identity:
        raise ValueError("storage counter changed")
    return written


def delta(start, stop):
    values = {"cpu_ns": stop.cpu_ns - start.cpu_ns, "disk_bytes": stop.disk_bytes - start.disk_bytes,
              "logical_bytes": stop.logical_bytes - start.logical_bytes, "footprint": stop.footprint}
    if min(values.values()) < 0:
        raise ValueError("counters moved backwards")
    return values


def wait(child, seconds=60):
    """Own reaping until wait4 succeeds, leaving cancellation to the fixture on timeout."""
    if child.returncode is not None:
        raise ValueError("child already reaped")
    deadline = time.monotonic() + seconds
    while True:
        pid, status, usage = os.wait4(child.pid, os.WNOHANG)
        if pid:
            child.returncode = os.waitstatus_to_exitcode(status)
            if child.returncode != 0:
                raise ValueError("benchmark failed")
            return round((usage.ru_utime + usage.ru_stime) * 10**9), usage.ru_maxrss
        if time.monotonic() >= deadline:
            raise TimeoutError("benchmark did not exit")
        time.sleep(0.01)


class Meter:
    """One candidate per trial. Sources and receivers may turn over independently."""

    def __init__(self, read=sample, reap=wait):
        self._read = read
        self._reap = reap
        self._pid = None
        self.observations = {}
        self.source_cpu_ns = 0
        self.rss = None

    def observe(self, pid, second=None):
        if self._pid is not None and pid != self._pid:
            raise ValueError("unexpected candidate")
        self._pid = pid
        key = len(self.observations) if second is None else second
        if key in self.observations:
            raise ValueError("duplicate observation")
        self.observations[key] = self._read(pid)
        return True

    def reap(self, child, role):
        total_ns, rss = self._reap(child)
        if role == "source":
            self.source_cpu_ns += total_ns
        elif role == "candidate":
            if child.pid != self._pid or self.rss is not None:
                raise ValueError("unexpected candidate exit")
            last = next(reversed(self.observations.values()))
            if not total_ns or abs(total_ns - last.cpu_ns) * 100 > 2 * total_ns:
                raise ValueError("cpu time mismatch")
            self.rss = rss
        elif role != "receiver":
            raise ValueError("unrecognized process role")

    def metrics(self, start, stop):
        if self.rss is None:
            raise ValueError("missing wait4 evidence")
        return {**delta(self.observations[start], self.observations[stop]),
                "rss": self.rss, "source_cpu_ns": self.source_cpu_ns}
