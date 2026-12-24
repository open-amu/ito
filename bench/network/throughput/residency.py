"""Prepare only a completed seed fixture, outside the measured transfer.

The diagnostic keeps its own evidence. It never authorizes a formal cold run.
"""

import ctypes as c
import mmap
import os
import stat
import sys
import time

from bench.baseline import cache


def _invalidate(fd, length):
    # Darwin sys/mman.h. A shared read-only mapping targets the file object,
    # avoiding a private copy. The mapping never escapes this call.
    ms_sync, ms_invalidate = 0x10, 0x02
    lib = c.CDLL(None, use_errno=True)
    lib.mmap.argtypes = [c.c_void_p, c.c_size_t, c.c_int, c.c_int, c.c_int, c.c_int64]
    lib.mmap.restype = c.c_void_p
    lib.msync.argtypes = [c.c_void_p, c.c_size_t, c.c_int]
    lib.msync.restype = c.c_int
    lib.munmap.argtypes = [c.c_void_p, c.c_size_t]
    lib.munmap.restype = c.c_int
    address = lib.mmap(None, length, mmap.PROT_READ, mmap.MAP_SHARED, fd, 0)
    if address == c.c_void_p(-1).value:
        raise OSError(c.get_errno(), "cannot map seed payload")
    try:
        if lib.msync(address, length, ms_sync | ms_invalidate):
            raise OSError(c.get_errno(), "cannot invalidate seed payload")
    finally:
        if lib.munmap(address, length):
            raise OSError(c.get_errno(), "cannot unmap seed payload")


def _validate_mode(mode):
    if sys.platform != "darwin" or mode not in ("cold", "hot"):
        raise ValueError("expected a macos hot or cold seed diagnostic")


def _observe(path, total, mode=None):
    count, pages = cache.resident_pages(path)
    if pages != total or not 0 <= count <= pages or pages < 1:
        raise ValueError(f"seed cache changed: {count}/{pages} pages, expected {total}")
    if mode is not None:
        outside = count if mode == "cold" else pages - count
        if outside * 100 > pages:
            raise ValueError(f"missed {mode} seed cache target: {count}/{pages} resident pages")
    return count


def _warm(fd, length):
    while length:
        data = os.read(fd, min(length, 1 << 20))
        if not data:
            raise ValueError("short seed payload")
        length -= len(data)


def prepare(path, mode):
    """Return page counts after conditioning and settling a private test file."""
    _validate_mode(mode)
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        info = os.fstat(fd)
        length = info.st_size
        if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                or not 0 < length <= 1 << 38 or length % mmap.PAGESIZE):
            raise ValueError("expected one page-aligned seed payload")
        total = length // mmap.PAGESIZE
        initial = _observe(path, total)
        # Drain prior writes in both arms. Only residency may differ at go.
        os.fsync(fd)
        if mode == "cold":
            _invalidate(fd, length)
        else:
            _warm(fd, length)
    finally:
        os.close(fd)
    prepared = _observe(path, total, mode)
    # A cold-only delay could move a peer across a throughput accounting tick.
    start = time.monotonic_ns()
    time.sleep(cache.COLD_SETTLE_SECONDS)
    elapsed = time.monotonic_ns() - start
    if elapsed < cache.COLD_SETTLE_SECONDS * 1_000_000_000:
        raise ValueError("incomplete seed cache preparation")
    return dict(total_pages=total, initial_pages=initial, prepared_pages=prepared,
                settle_ns=elapsed, resident_pages=_observe(path, total, mode))


def confirm(path, mode, evidence):
    """Recheck after the receiver handshake, before the supervisor issues go."""
    _validate_mode(mode)
    return _observe(path, evidence["total_pages"], mode)
