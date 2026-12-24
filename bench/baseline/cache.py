"""Check residence without reading file contents or retaining a cache mapping."""

import ctypes as c
import mmap
import os
import stat
import subprocess
import sys
import time


COLD_SETTLE_SECONDS = 5
FIELDS = frozenset({"resident_pages", "total_pages", "post_purge_pages", "cold_settle_ns"})


def resident_pages(path):
    if sys.platform != "darwin":
        raise ValueError("macos required")
    lib = c.CDLL(None, use_errno=True)
    query = lib.mincore
    query.argtypes = [c.c_void_p, c.c_size_t, c.c_void_p]
    query.restype = c.c_int
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        info = os.fstat(fd)
        length = info.st_size
        if not stat.S_ISREG(info.st_mode) or not 0 < length <= 1 << 38:
            raise ValueError("invalid cache sample")
        pages = (length + mmap.PAGESIZE - 1) // mmap.PAGESIZE
        flags = (c.c_ubyte * pages)()
        # A private writable mapping allows ctypes to borrow the base address.
        # No page is touched and the file descriptor is strictly read-only.
        with mmap.mmap(fd, length, access=mmap.ACCESS_COPY) as view:
            address = c.addressof(c.c_char.from_buffer(view))
            if query(address, length, flags):
                raise OSError(c.get_errno(), "residency unavailable")
        return sum(flag & 1 for flag in flags), pages
    finally:
        os.close(fd)


def _sample(path, mode, measure):
    count, pages = measure(path)
    if not 0 <= count <= pages or pages < 1:
        raise ValueError("invalid page counts")
    if (count if mode == "cold" else pages - count) * 100 > pages:
        raise ValueError("cache target missed")
    return count, pages


def prepare(path, mode, *, measure=resident_pages, invoke=subprocess.run, delay=time.sleep,
            now=time.monotonic_ns):
    """Purge only for the cold group. A failed check invalidates the whole pair."""
    if mode == "cold":
        invoke(["sudo", "-n", "/usr/sbin/purge"], check=True, timeout=60,
               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    elif mode == "hot":
        with open(path, "rb") as data:
            while data.read(1024 * 1024):
                pass
    else:
        raise ValueError("unknown cache mode")
    count, pages = _sample(path, mode, measure)
    evidence = {"total_pages": pages}
    if mode == "cold":
        # Keep the system-wide purge tail outside the timed work. Never
        # choose an interval from the participant's speed or defer its exit gate.
        evidence["post_purge_pages"] = count
        start = now()
        delay(COLD_SETTLE_SECONDS)
        elapsed = now() - start
        if elapsed < COLD_SETTLE_SECONDS * 1_000_000_000:
            raise ValueError("incomplete cold cache preparation")
        evidence["cold_settle_ns"] = elapsed
        count, current = _sample(path, mode, measure)
        if current != pages:
            raise ValueError("cache sample changed")
    evidence["resident_pages"] = count
    return evidence
