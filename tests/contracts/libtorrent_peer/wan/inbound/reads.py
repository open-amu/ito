"""A direct recheck can bypass native counters. Observe reads of the actual
payload inode, including cached reads. Require a positive control first.
"""

import ctypes
import os
import signal
import struct
import sys


def observe():
    signal.alarm(30)
    libc = ctypes.CDLL(None)
    libc.inotify_add_watch.argtypes = (ctypes.c_int, ctypes.c_char_p, ctypes.c_uint32)
    fd = libc.inotify_init1(os.O_CLOEXEC | os.O_NONBLOCK)
    assert fd >= 0
    try:
        control = sys.stdin.buffer
        # The driver is holding an accepted peer and its listener. Keep
        # this child alive so a descriptor leak would prevent reuse.
        sys.stdout.buffer.write(b"F")
        sys.stdout.buffer.flush()
        length = int.from_bytes(control.read(4), "big")
        assert 0 < length <= 4096
        path = control.read(length)
        assert len(path) == length
        # IN_ACCESS | IN_MODIFY | IN_DELETE_SELF | IN_MOVE_SELF. Queue
        # overflow or a removed watch will also produce a failing event.
        watch = libc.inotify_add_watch(fd, path, 0xC03)
        assert watch >= 0
        with open(path, "rb", buffering=0) as payload:
            assert payload.read(1) == b"A"
            assert os.read(fd, 4096) == struct.pack("iIII", watch, 1, 0, 0)
            sys.stdout.buffer.write(b"R")
            sys.stdout.buffer.flush()
            assert control.read(1) == b"E"
            try:
                os.read(fd, 4096)
            except BlockingIOError:
                return
            raise AssertionError("unexpected payload access during replacement")
    finally:
        os.close(fd)


if __name__ == "__main__":
    if not __debug__ or os.environ.get("ITO_ISOLATED_WAN") != "1":
        raise SystemExit("isolated fixture required")
    try:
        observe()
    except OSError:
        raise SystemExit("payload access observation failed") from None
