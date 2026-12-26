"""Read whole-child CPU and process I/O for a single Windows diagnostic arm."""

from contextlib import contextmanager
import ctypes as ct
from ctypes import wintypes as w
import json
import subprocess

from tools.windows.fixtures import api


class IoCounters(ct.Structure):
    _fields_ = [(name, ct.c_uint64) for name in (
        "read_ops", "write_ops", "other_ops", "read_bytes", "write_bytes", "other_bytes")]


def counters(handle):
    """Process transfers include pipes and cached writes, irrespective of physical writeback."""
    times = api("kernel32", "GetProcessTimes", w.BOOL, w.HANDLE, *([ct.POINTER(w.FILETIME)] * 4))
    io = api("kernel32", "GetProcessIoCounters", w.BOOL, w.HANDLE, ct.POINTER(IoCounters))
    creation, exit_time, kernel, user = [w.FILETIME() for _ in range(4)]
    usage = IoCounters()
    if not times(handle, creation, exit_time, kernel, user) or not io(handle, usage):
        raise ct.WinError(ct.get_last_error())
    ticks = sum((time.dwHighDateTime << 32) | time.dwLowDateTime for time in (kernel, user))
    return {"cpu_100ns": ticks, "process_write_bytes": usage.write_bytes}


@contextmanager
def observe(child):
    """Pin the blocked child and return whole-process counts only after a clean exit."""
    query = api("kernel32", "OpenProcess", w.HANDLE, w.DWORD, w.BOOL, w.DWORD)
    close = api("kernel32", "CloseHandle", w.BOOL, w.HANDLE)
    handle = query(0x1000, False, child.pid)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not handle:
        raise ct.WinError(ct.get_last_error())
    try:
        usage = {}
        yield usage
        if child.returncode != 0:
            raise ValueError("diagnostic child did not finish successfully")
        usage.update(counters(handle))
    finally:
        if not close(handle):
            raise ct.WinError(ct.get_last_error())


def run(binary, directory, arm, *, command="windows-io"):
    """Own one child and its query handle through exit. Kill and reap on timeout or interruption."""
    with subprocess.Popen([binary, command], cwd=directory,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        # The child blocks on stdin until its process object has been pinned.
        try:
            with observe(child) as usage:
                output, _ = child.communicate((arm + "\n").encode("ascii"), timeout=120)
                if child.returncode:
                    raise ValueError("file diagnostic child failed")
            return {**json.loads(output), **usage}
        finally:
            if child.poll() is None:
                child.kill()
                child.communicate()
